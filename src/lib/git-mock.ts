/**
 * Browser-preview mock for the Git workspace (src/shared/git.ts → GitApi).
 * One stateful, generated repository shared by every mock project:
 *
 *  - ~70 commits on `main` with feature branches merged through pull
 *    requests (real merge graph), release tags, an `origin` remote one
 *    commit behind, open branches ahead/behind their upstreams
 *  - a working tree with staged / unstaged / untracked files and diffs that
 *    have several hunks (hunk staging works), stashes, config, .gitignore
 *  - a signed-in GitHub (gh) with pull requests in every state, CI checks,
 *    reviews, comments, Actions runs and issues
 *
 * Mutations change the state (stage, commit, switch, merge, stash, tag, push…)
 * so the UI can be exercised end to end without the desktop app.
 */
import type { GitActionResult, GitFileEntry, GitStatus } from '../shared/types'
import type {
  GhIssue,
  GhOp,
  GhPullRequestDetail,
  GhRepoInfo,
  GhRepoMeta,
  GhRun,
  GhStatus,
  GitApi,
  GitBranch,
  GitCommit,
  GitCommitDetail,
  GitDiffReq,
  GitFileStat,
  GitOp,
  GitRead,
  GitRemote,
  GitStash,
  GitTag,
} from '../shared/git'

// ------------------------------------------------------------------ helpers

function rng(seed: number) {
  let a = seed >>> 0
  return () => {
    a = (a + 0x6d2b79f5) >>> 0
    let t = a
    t = Math.imul(t ^ (t >>> 15), t | 1)
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61)
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296
  }
}

const rand = rng(20261205)
const pick = <T,>(xs: T[]): T => xs[Math.floor(rand() * xs.length)]
const hex = (n: number) => Array.from({ length: n }, () => '0123456789abcdef'[Math.floor(rand() * 16)]).join('')
const ok = <T,>(data: T): GitRead<T> => ({ ok: true, data })
const fail = (error: string): GitRead<never> => ({ ok: false, error })
const done = (command: string, output = ''): GitActionResult => ({ ok: true, output, command })
const nope = (command: string, error: string): GitActionResult => ({ ok: false, error, command })
const delay = (ms = 120) => new Promise((r) => setTimeout(r, ms))
const clone = <T,>(v: T): T => JSON.parse(JSON.stringify(v)) as T

const PEOPLE = [
  { name: 'Ada Lovelace', email: 'ada@example.com', login: 'ada-l' },
  { name: 'Grace Hopper', email: 'grace@example.com', login: 'grace-h' },
  { name: 'Linus Park', email: 'linus@example.com', login: 'linus-p' },
  { name: 'You', email: 'you@example.com', login: 'devflow-user' },
]
const ME = PEOPLE[3]

const FILES = [
  'src/App.tsx',
  'src/main.tsx',
  'src/pages/Dashboard.tsx',
  'src/pages/Settings.tsx',
  'src/components/Sidebar.tsx',
  'src/components/TopBar.tsx',
  'src/lib/api.ts',
  'src/lib/format.ts',
  'src/state/store.ts',
  'src/styles/index.css',
  'package.json',
  'README.md',
  'vite.config.ts',
  'tsconfig.json',
  'src/hooks/useProjects.ts',
  'src/components/charts/Area.tsx',
]

const SUBJECTS = [
  'Add dark mode toggle to the top bar',
  'Fix race when the dashboard refreshes twice',
  'Refactor store selectors',
  'Bump vite to 8.1',
  'Improve sidebar keyboard navigation',
  'Cache API responses for 30 seconds',
  'Show build duration in the activity feed',
  'Handle empty project lists gracefully',
  'Extract chart tooltip into its own component',
  'Tighten TypeScript strictness',
  'Polish settings page spacing',
  'Add retry with backoff to the API client',
  'Document environment variables',
  'Remove unused dependencies',
  'Speed up initial render by deferring charts',
  'Fix focus ring on icon buttons',
  'Add unit tests for format helpers',
  'Rename useData to useProjects',
  'Make the command palette fuzzy',
  'Log slow requests in development',
]

interface MockCommit {
  sha: string
  parents: string[]
  author: (typeof PEOPLE)[number]
  date: number
  subject: string
  body: string
  files: GitFileStat[]
}

function filesFor(n = 1 + Math.floor(rand() * 4)): GitFileStat[] {
  const used = new Set<string>()
  const out: GitFileStat[] = []
  while (out.length < n) {
    const path = pick(FILES)
    if (used.has(path)) continue
    used.add(path)
    const r = rand()
    const status = r < 0.12 ? 'A' : r < 0.17 ? 'D' : 'M'
    out.push({
      path,
      status,
      additions: status === 'D' ? 0 : 1 + Math.floor(rand() * 60),
      deletions: status === 'A' ? 0 : Math.floor(rand() * 30),
      binary: false,
    })
  }
  return out
}

// ------------------------------------------------------------------ fake patches

const CODE = [
  "import { useEffect, useState } from 'react'",
  "import { api } from '../lib/api'",
  'export function useProjects() {',
  '  const [items, setItems] = useState<Project[]>([])',
  '  const [loading, setLoading] = useState(true)',
  '  useEffect(() => {',
  '    let cancelled = false',
  '    api.listProjects().then((list) => {',
  '      if (!cancelled) setItems(list)',
  '    })',
  '    return () => {',
  '      cancelled = true',
  '    }',
  '  }, [])',
  '  return { items, loading }',
  '}',
  'const TTL_MS = 30_000',
  "  if (!res.ok) throw new Error(`Request failed: ${res.status}`)",
  '  const cached = cache.get(key)',
  '  if (cached && Date.now() - cached.at < TTL_MS) return cached.value',
  '  return <Sidebar collapsed={collapsed} onToggle={() => setCollapsed((c) => !c)} />',
  "    className=\"flex items-center gap-2 rounded-lg px-3 py-2 text-sm\"",
  '  // keep the previous page visible while the next one loads',
  '  const total = rows.reduce((sum, r) => sum + r.value, 0)',
  "  document.documentElement.dataset.theme = dark ? 'dark' : 'light'",
]

function line(seed: () => number) {
  return CODE[Math.floor(seed() * CODE.length)]
}

function fakePatch(path: string, status: string, adds: number, dels: number, seedNum: number, oldPath?: string): string {
  const r = rng(seedNum)
  const a = oldPath ?? path
  const head = [`diff --git a/${a} b/${path}`]
  if (status === 'A') head.push('new file mode 100644', `index 0000000..${hex(7)}`, '--- /dev/null', `+++ b/${path}`)
  else if (status === 'D') head.push('deleted file mode 100644', `index ${hex(7)}..0000000`, `--- a/${a}`, '+++ /dev/null')
  else {
    if (oldPath && oldPath !== path) head.push('similarity index 88%', `rename from ${oldPath}`, `rename to ${path}`)
    head.push(`index ${hex(7)}..${hex(7)} 100644`, `--- a/${a}`, `+++ b/${path}`)
  }
  if (status === 'A') {
    const n = Math.max(1, Math.min(adds, 40))
    return [...head, `@@ -0,0 +1,${n} @@`, ...Array.from({ length: n }, () => '+' + line(r))].join('\n') + '\n'
  }
  if (status === 'D') {
    const n = Math.max(1, Math.min(dels, 40))
    return [...head, `@@ -1,${n} +0,0 @@`, ...Array.from({ length: n }, () => '-' + line(r))].join('\n') + '\n'
  }
  // modified: split the change across 1–3 hunks with context
  const hunks = Math.max(1, Math.min(3, Math.ceil((adds + dels) / 12)))
  const out = [...head]
  let oldLine = 4 + Math.floor(r() * 10)
  let newLine = oldLine
  let addLeft = Math.min(adds, 45)
  let delLeft = Math.min(dels, 30)
  for (let h = 0; h < hunks; h++) {
    const ha = h === hunks - 1 ? addLeft : Math.ceil(addLeft / (hunks - h))
    const hd = h === hunks - 1 ? delLeft : Math.ceil(delLeft / (hunks - h))
    addLeft -= ha
    delLeft -= hd
    const ctxBefore = [line(r), line(r), line(r)]
    const ctxAfter = [line(r), line(r), line(r)]
    const body: string[] = ctxBefore.map((l) => ' ' + l)
    // pair deletions with replacements so intra-line highlighting has something to show
    const pairs = Math.min(ha, hd)
    for (let i = 0; i < pairs; i++) {
      const base = line(r)
      body.push('-' + base)
    }
    for (let i = pairs; i < hd; i++) body.push('-' + line(r))
    for (let i = 0; i < pairs; i++) {
      const prev = body[3 + i].slice(1)
      body.push('+' + prev.replace(/(\w+)(\W*)$/, (_m, w: string, t: string) => `${w}Next${t}`))
    }
    for (let i = pairs; i < ha; i++) body.push('+' + line(r))
    body.push(...ctxAfter.map((l) => ' ' + l))
    const oldCount = 6 + hd
    const newCount = 6 + ha
    out.push(`@@ -${oldLine},${oldCount} +${newLine},${newCount} @@ ${pick(['export function useProjects() {', 'function request(path: string) {', 'export default function App() {', ''])}`.trimEnd())
    out.push(...body)
    oldLine += oldCount + 12 + Math.floor(r() * 20)
    newLine += newCount + 12 + Math.floor(r() * 20) + (ha - hd)
    newLine = Math.max(newLine, oldLine - 30)
  }
  return out.join('\n') + '\n'
}

const DASHBOARD_PATCH = `diff --git a/src/pages/Dashboard.tsx b/src/pages/Dashboard.tsx
index 3f1c2aa..9b07e41 100644
--- a/src/pages/Dashboard.tsx
+++ b/src/pages/Dashboard.tsx
@@ -12,9 +12,12 @@ import { StatCard } from '../components/StatCard'
 export function Dashboard() {
   const { projects, runtime } = useApp()
-  const running = projects.filter((p) => runtime[p.id]?.status === 'running')
+  const running = useMemo(
+    () => projects.filter((p) => runtime[p.id]?.status === 'running'),
+    [projects, runtime],
+  )
   const [range, setRange] = useState<'1h' | '24h'>('1h')

   return (
     <div className="flex flex-col gap-6 p-6">
@@ -41,7 +44,7 @@ export function Dashboard() {
         <StatCard label="Projects" value={projects.length} />
         <StatCard label="Running" value={running.length} tone="emerald" />
-        <StatCard label="Ports in use" value={ports.length} />
+        <StatCard label="Ports in use" value={ports.length} tone="sky" hint="Across all projects" />
       </div>

       <section className="grid grid-cols-2 gap-4">
@@ -78,6 +81,11 @@ export function Dashboard() {
           <ActivityFeed items={activity} />
         </div>
       </section>
+
+      <section>
+        <h3 className="mb-2 text-sm font-semibold text-slate-400">Recent builds</h3>
+        <BuildHistory limit={5} />
+      </section>
     </div>
   )
 }
`

const APP_PATCH = `diff --git a/src/App.tsx b/src/App.tsx
index 7a1b2c3..d4e5f60 100644
--- a/src/App.tsx
+++ b/src/App.tsx
@@ -3,7 +3,8 @@ import { BrowserRouter, Route, Routes } from 'react-router-dom'
 import { Sidebar } from './components/Sidebar'
 import { TopBar } from './components/TopBar'
-import { Dashboard } from './pages/Dashboard'
+import { lazy, Suspense } from 'react'
+const Dashboard = lazy(() => import('./pages/Dashboard').then((m) => ({ default: m.Dashboard })))
 import { Settings } from './pages/Settings'

 export default function App() {
@@ -18,7 +19,9 @@ export default function App() {
         <main className="min-w-0 flex-1">
           <Routes>
-            <Route path="/" element={<Dashboard />} />
+            <Route path="/" element={<Suspense fallback={null}><Dashboard /></Suspense>} />
             <Route path="/settings" element={<Settings />} />
           </Routes>
         </main>
`

const NOTES_PATCH = `diff --git a/notes.md b/notes.md
new file mode 100644
index 0000000..e69de29
--- /dev/null
+++ b/notes.md
@@ -0,0 +1,9 @@
+# Release notes — 0.4
+
+- Git workspace: branches, history graph, hunk staging
+- Pull requests from inside the app (create, review, merge)
+- Actions runs and issues at a glance
+
+## Todo
+- [ ] screenshots for the README
+- [ ] announce in the changelog
`

// ------------------------------------------------------------------ repository state

interface State {
  commits: MockCommit[]
  byId: Map<string, MockCommit>
  heads: Record<string, string>
  remotes: Record<string, string>
  upstream: Record<string, string>
  current: string | null
  detached: string | null
  staged: GitFileEntry[]
  unstaged: GitFileEntry[]
  untracked: string[]
  patches: Record<string, string>
  stashes: Array<GitStash & { files: GitFileStat[] }>
  tags: GitTag[]
  remoteList: GitRemote[]
  config: { local: Record<string, string>; global: Record<string, string> }
  ignore: string
  operation?: GitStatus['operation']
  fetchedAt: number
  prs: GhPullRequestDetail[]
  runs: GhRun[]
  issues: GhIssue[]
  nextPr: number
}

function buildState(): State {
  const commits: MockCommit[] = []
  const byId = new Map<string, MockCommit>()
  let t = Date.now() - 46 * 86400_000
  const add = (parents: string[], subject: string, author = pick(PEOPLE), body = '', files = filesFor()): MockCommit => {
    t += (2 + rand() * 14) * 3600_000
    const c: MockCommit = { sha: hex(40), parents, author, date: t, subject, body, files }
    commits.push(c)
    byId.set(c.sha, c)
    return c
  }
  const tags: GitTag[] = []
  let main = add([], 'Initial commit', PEOPLE[0], 'Scaffold the app with Vite, React and Tailwind.', [
    { path: 'package.json', status: 'A', additions: 32, deletions: 0, binary: false },
    { path: 'src/main.tsx', status: 'A', additions: 12, deletions: 0, binary: false },
    { path: 'src/App.tsx', status: 'A', additions: 40, deletions: 0, binary: false },
    { path: 'README.md', status: 'A', additions: 18, deletions: 0, binary: false },
  ]).sha
  let pr = 1
  const featureNames = ['sidebar-shortcuts', 'api-cache', 'charts', 'settings-polish', 'palette', 'build-history', 'strict-ts']
  for (let round = 0; round < featureNames.length; round++) {
    for (let i = 0; i < 2 + Math.floor(rand() * 3); i++) main = add([main], pick(SUBJECTS)).sha
    // feature branch off main, merged back via a pull request
    let feat = main
    const who = pick(PEOPLE.slice(0, 3))
    for (let i = 0; i < 2 + Math.floor(rand() * 3); i++) feat = add([feat], pick(SUBJECTS), who).sha
    if (rand() < 0.6) main = add([main], pick(SUBJECTS)).sha
    main = add([main, feat], `Merge pull request #${pr} from example/feature/${featureNames[round]}`, PEOPLE[3], pick(SUBJECTS), []).sha
    pr++
    if (round === 2 || round === 4 || round === 6) {
      const v = `v0.${round === 2 ? '1.0' : round === 4 ? '2.0' : '3.0'}`
      tags.push({ name: v, sha: main, annotated: true, date: t, subject: `Release ${v.slice(1)}`, tagger: PEOPLE[0].name })
    }
  }
  for (let i = 0; i < 3; i++) main = add([main], pick(SUBJECTS)).sha
  tags.push({ name: 'v0.3.2', sha: main, annotated: false, date: t, subject: commits[commits.length - 1].subject })
  const originMain = main
  // open branches
  let gw = originMain
  for (const s of ['Git workspace: branch switcher and sync bar', 'Git workspace: hunk staging', 'Git workspace: history graph']) gw = add([gw], s, ME).sha
  const originGw = commits[commits.length - 2].sha
  let env = commits[commits.length - 12].sha
  for (const s of ['Parse quoted values with escapes', 'Keep comments when saving .env files']) env = add([env], s, PEOPLE[1]).sha
  let dep = originMain
  dep = add([dep], 'Bump vite from 8.1.4 to 8.1.5', { name: 'dependabot[bot]', email: 'bot@example.com', login: 'dependabot' }, '', [
    { path: 'package.json', status: 'M', additions: 1, deletions: 1, binary: false },
    { path: 'package-lock.json', status: 'M', additions: 24, deletions: 24, binary: false },
  ]).sha
  // local main one commit ahead of origin/main
  main = add([main], 'Show the fetched-ago time in the sync bar', ME).sha

  const patches: Record<string, string> = {
    'src/pages/Dashboard.tsx': DASHBOARD_PATCH,
    'src/App.tsx': APP_PATCH,
    'notes.md': NOTES_PATCH,
  }

  const st: State = {
    commits,
    byId,
    heads: { main, 'feature/git-workspace': gw, 'fix/env-parser': env, 'release/0.3': tags.find((x) => x.name === 'v0.3.0')!.sha },
    remotes: {
      'origin/main': originMain,
      'origin/feature/git-workspace': originGw,
      'origin/fix/env-parser': env,
      'origin/dependabot/npm/vite-8.1.5': dep,
    },
    upstream: { main: 'origin/main', 'feature/git-workspace': 'origin/feature/git-workspace', 'fix/env-parser': 'origin/fix/env-parser' },
    current: 'main',
    detached: null,
    staged: [{ path: 'src/App.tsx', index: 'M', worktree: '.' }],
    unstaged: [{ path: 'src/pages/Dashboard.tsx', index: '.', worktree: 'M' }],
    untracked: ['notes.md'],
    patches,
    stashes: [
      {
        index: 0,
        ref: 'stash@{0}',
        sha: hex(40),
        message: 'Experiment: virtualized project table',
        branch: 'main',
        date: Date.now() - 2 * 86400_000,
        files: [
          { path: 'src/components/ProjectTable.tsx', status: 'M', additions: 48, deletions: 17, binary: false },
          { path: 'src/lib/virtual.ts', status: 'A', additions: 61, deletions: 0, binary: false, untracked: true },
        ],
      },
      {
        index: 1,
        ref: 'stash@{1}',
        sha: hex(40),
        message: 'DevFlow: auto-stash before switching to fix/env-parser',
        branch: 'feature/git-workspace',
        date: Date.now() - 6 * 86400_000,
        files: [{ path: 'src/state/store.ts', status: 'M', additions: 6, deletions: 2, binary: false }],
      },
    ],
    tags: tags.reverse(),
    remoteList: [
      {
        name: 'origin',
        fetchUrl: 'https://github.com/example/my-next-app.git',
        pushUrl: 'https://github.com/example/my-next-app.git',
        github: { host: 'github.com', owner: 'example', name: 'my-next-app' },
        webUrl: 'https://github.com/example/my-next-app',
      },
    ],
    config: {
      local: { 'pull.rebase': 'false', 'core.autocrlf': 'true' },
      global: {
        'user.name': ME.name,
        'user.email': ME.email,
        'init.defaultbranch': 'main',
        'credential.helper': 'manager',
        'push.autosetupremote': 'true',
        'fetch.prune': 'true',
      },
    },
    ignore: '# dependencies\nnode_modules/\n\n# builds\ndist/\n.next/\n\n# env\n.env.local\n.env.*.local\n\n# logs\n*.log\n',
    fetchedAt: Date.now() - 4 * 60_000,
    prs: [],
    runs: [],
    issues: [],
    nextPr: 0,
  }
  buildGithub(st, pr, { gw, env, dep })
  return st
}

const iso = (msAgo: number) => new Date(Date.now() - msAgo).toISOString()
const user = (p: (typeof PEOPLE)[number] | { login: string; name: string }) => ({ login: p.login, name: p.name })

function checks(kind: 'pass' | 'fail' | 'running'): GhPullRequestDetail['statusCheckRollup'] {
  const base = [
    { name: 'build', workflowName: 'CI' },
    { name: 'test (ubuntu-latest)', workflowName: 'CI' },
    { name: 'test (windows-latest)', workflowName: 'CI' },
    { name: 'lint', workflowName: 'CI' },
  ]
  return [
    ...base.map((c, i) => ({
      __typename: 'CheckRun' as const,
      ...c,
      status: kind === 'running' && i > 1 ? 'IN_PROGRESS' : 'COMPLETED',
      conclusion: kind === 'running' && i > 1 ? '' : kind === 'fail' && i === 2 ? 'FAILURE' : 'SUCCESS',
      detailsUrl: 'https://github.com/example/my-next-app/actions',
      startedAt: iso(3600_000),
      completedAt: iso(3000_000),
    })),
    { __typename: 'StatusContext' as const, context: 'vercel/preview', state: kind === 'fail' ? 'SUCCESS' : 'SUCCESS', description: 'Preview deployment ready', targetUrl: 'https://example.com' },
  ]
}

function buildGithub(st: State, firstPr: number, tips: { gw: string; env: string; dep: string }) {
  const filesOf = (tip: string, base = st.remotes['origin/main']) => {
    const all = new Map<string, GitFileStat>()
    for (const c of commitsBetween(st, base, tip)) for (const f of c.files) all.set(f.path, f)
    return [...all.values()]
  }
  const mk = (
    n: number,
    o: Partial<GhPullRequestDetail> & Pick<GhPullRequestDetail, 'title' | 'headRefName'>,
    tip: string | null,
  ): GhPullRequestDetail => {
    const files = tip ? filesOf(tip) : filesFor(3)
    const commits = tip ? commitsBetween(st, st.remotes['origin/main'], tip) : []
    return {
      number: n,
      state: 'OPEN',
      isDraft: false,
      author: user(PEOPLE[0]),
      baseRefName: 'main',
      createdAt: iso(3 * 86400_000),
      updatedAt: iso(3 * 3600_000),
      url: `https://github.com/example/my-next-app/pull/${n}`,
      reviewDecision: 'REVIEW_REQUIRED',
      labels: [],
      additions: files.reduce((s, f) => s + f.additions, 0),
      deletions: files.reduce((s, f) => s + f.deletions, 0),
      changedFiles: files.length,
      statusCheckRollup: checks('pass'),
      isCrossRepository: false,
      headRepositoryOwner: { login: 'example' },
      reviewRequests: [],
      assignees: [],
      mergeable: 'MERGEABLE',
      body: '',
      headRefOid: tip ?? hex(40),
      mergeStateStatus: 'CLEAN',
      reviews: [],
      latestReviews: [],
      comments: [],
      commits: commits.map((c) => ({
        oid: c.sha,
        messageHeadline: c.subject,
        authoredDate: new Date(c.date).toISOString(),
        authors: [{ login: c.author.login, name: c.author.name }],
      })),
      files: files.map((f) => ({ path: f.path, additions: f.additions, deletions: f.deletions, changeType: f.status === 'A' ? 'ADDED' : f.status === 'D' ? 'DELETED' : 'MODIFIED' })),
      ...o,
    }
  }
  const n0 = firstPr
  st.prs = [
    mk(
      n0,
      {
        title: 'Git workspace: branches, history graph and hunk staging',
        headRefName: 'feature/git-workspace',
        author: user(ME),
        isDraft: false,
        reviewDecision: 'APPROVED',
        labels: [
          { name: 'enhancement', color: 'a2eeef' },
          { name: 'ui', color: '7057ff' },
        ],
        assignees: [user(ME)],
        body: '## What\nA full Git workspace inside the project page.\n\n- Branch switcher with search and remote branches\n- History graph with commit details\n- Hunk-level stage / unstage / discard\n\n## How to test\n1. Open a project → **Git**\n2. Switch branches, stage a hunk, commit\n\nCloses #12',
        reviews: [
          { author: user(PEOPLE[1]), body: 'Looks great — the graph is really readable.', state: 'APPROVED', submittedAt: iso(5 * 3600_000) },
        ],
        latestReviews: [{ author: user(PEOPLE[1]), body: 'Looks great — the graph is really readable.', state: 'APPROVED', submittedAt: iso(5 * 3600_000) }],
        comments: [
          { author: user(PEOPLE[2]), body: 'Could the diff viewer remember split/unified per project?', createdAt: iso(20 * 3600_000) },
          { author: user(ME), body: 'Good idea — it now persists in localStorage.', createdAt: iso(18 * 3600_000) },
        ],
        closingIssuesReferences: [{ number: 12, title: 'In-app Git client' }],
      },
      tips.gw,
    ),
    mk(
      n0 + 1,
      {
        title: 'Keep comments and quoting when saving .env files',
        headRefName: 'fix/env-parser',
        author: user(PEOPLE[1]),
        reviewDecision: 'CHANGES_REQUESTED',
        statusCheckRollup: checks('fail'),
        labels: [{ name: 'bug', color: 'd73a4a' }],
        reviewRequests: [{ login: ME.login }],
        mergeable: 'CONFLICTING',
        mergeStateStatus: 'DIRTY',
        body: 'Saving an env file dropped comments and re-quoted values. This keeps the original lines untouched unless they changed.',
        reviews: [
          { author: user(PEOPLE[0]), body: 'Please add a test for values that contain `#`.', state: 'CHANGES_REQUESTED', submittedAt: iso(26 * 3600_000) },
        ],
        latestReviews: [{ author: user(PEOPLE[0]), body: 'Please add a test for values that contain `#`.', state: 'CHANGES_REQUESTED', submittedAt: iso(26 * 3600_000) }],
      },
      tips.env,
    ),
    mk(
      n0 + 2,
      {
        title: 'Bump vite from 8.1.4 to 8.1.5',
        headRefName: 'dependabot/npm/vite-8.1.5',
        author: { login: 'dependabot', name: 'dependabot[bot]', is_bot: true },
        labels: [
          { name: 'dependencies', color: '0366d6' },
          { name: 'javascript', color: '168700' },
        ],
        statusCheckRollup: checks('running'),
        reviewRequests: [{ login: ME.login }],
        body: 'Bumps [vite](https://github.com/vitejs/vite) from 8.1.4 to 8.1.5.\n\n**Release notes**: bug fixes for HMR on Windows.',
      },
      tips.dep,
    ),
    mk(
      n0 + 3,
      {
        title: 'WIP: virtualized project table',
        headRefName: 'perf/virtual-table',
        author: user(ME),
        isDraft: true,
        reviewDecision: '',
        statusCheckRollup: [],
        body: 'Draft — measuring render time with 500 projects first.',
      },
      null,
    ),
    mk(
      n0 - 1,
      {
        title: 'Strict TypeScript across the app',
        headRefName: 'feature/strict-ts',
        author: user(PEOPLE[2]),
        state: 'MERGED',
        reviewDecision: 'APPROVED',
        mergedAt: iso(9 * 86400_000),
        mergedBy: user(ME),
        updatedAt: iso(9 * 86400_000),
        createdAt: iso(12 * 86400_000),
        body: 'Turns on `strict` and fixes the fallout.',
      },
      null,
    ),
    mk(
      n0 - 2,
      {
        title: 'Try a canvas-based chart renderer',
        headRefName: 'experiment/canvas-charts',
        author: user(PEOPLE[0]),
        state: 'CLOSED',
        reviewDecision: '',
        closedAt: iso(15 * 86400_000),
        updatedAt: iso(15 * 86400_000),
        createdAt: iso(18 * 86400_000),
        body: 'Closing — SVG is fast enough after the memoization work.',
      },
      null,
    ),
  ]
  st.nextPr = n0 + 4
  const runKinds: Array<[string, string, string, string, number]> = [
    ['CI', 'in_progress', '', 'feature/git-workspace', 6 * 60_000],
    ['CI', 'completed', 'success', 'main', 50 * 60_000],
    ['CI', 'completed', 'failure', 'fix/env-parser', 3 * 3600_000],
    ['Deploy preview', 'completed', 'success', 'feature/git-workspace', 4 * 3600_000],
    ['CodeQL', 'completed', 'success', 'main', 9 * 3600_000],
    ['CI', 'queued', '', 'dependabot/npm/vite-8.1.5', 2 * 60_000],
    ['Release', 'completed', 'success', 'main', 3 * 86400_000],
    ['CI', 'completed', 'cancelled', 'perf/virtual-table', 4 * 86400_000],
  ]
  st.runs = runKinds.map(([wf, status, conclusion, branch, ago], i) => ({
    databaseId: 9_000_000 + i,
    number: 412 - i,
    displayTitle: st.prs.find((p) => p.headRefName === branch)?.title ?? pick(SUBJECTS),
    name: wf,
    workflowName: wf,
    status,
    conclusion,
    event: branch === 'main' ? 'push' : 'pull_request',
    headBranch: branch,
    headSha: hex(40),
    createdAt: iso(ago),
    updatedAt: iso(Math.max(0, ago - 4 * 60_000)),
    startedAt: iso(ago),
    url: `https://github.com/example/my-next-app/actions/runs/${9_000_000 + i}`,
    attempt: 1,
  }))
  const issue = (number: number, title: string, labels: string[], who: (typeof PEOPLE)[number], ago: number, state: 'OPEN' | 'CLOSED' = 'OPEN'): GhIssue => ({
    number,
    title,
    state,
    author: user(who),
    labels: labels.map((name) => ({ name, color: name === 'bug' ? 'd73a4a' : name === 'enhancement' ? 'a2eeef' : 'cfd3d7' })),
    assignees: who === ME ? [user(ME)] : [],
    createdAt: iso(ago),
    updatedAt: iso(ago / 3),
    closedAt: state === 'CLOSED' ? iso(ago / 4) : null,
    url: `https://github.com/example/my-next-app/issues/${number}`,
  })
  st.issues = [
    issue(12, 'In-app Git client', ['enhancement'], ME, 9 * 86400_000),
    issue(31, 'Port conflict dialog loses focus on Windows 11', ['bug'], PEOPLE[2], 2 * 86400_000),
    issue(29, 'Remember the last opened project tab', ['enhancement', 'good first issue'], PEOPLE[1], 5 * 86400_000),
    issue(27, 'Dark theme: low contrast in charts', ['bug', 'ui'], PEOPLE[0], 7 * 86400_000),
    issue(22, 'Support pnpm workspaces in the scanner', ['enhancement'], PEOPLE[1], 13 * 86400_000),
    issue(18, 'Crash when a project folder is deleted', ['bug'], PEOPLE[2], 20 * 86400_000, 'CLOSED'),
  ]
}

function reachable(st: State, tips: string[]): Set<string> {
  const seen = new Set<string>()
  const stack = [...tips]
  while (stack.length) {
    const s = stack.pop()!
    if (seen.has(s)) continue
    seen.add(s)
    const c = st.byId.get(s)
    if (c) stack.push(...c.parents)
  }
  return seen
}

function commitsBetween(st: State, base: string, head: string): MockCommit[] {
  const exclude = reachable(st, [base])
  const inc = reachable(st, [head])
  return st.commits.filter((c) => inc.has(c.sha) && !exclude.has(c.sha)).reverse()
}

function resolve(st: State, rev: string): string | null {
  if (rev === 'HEAD') return st.detached ?? (st.current ? st.heads[st.current] : null)
  if (st.heads[rev]) return st.heads[rev]
  if (st.remotes[rev]) return st.remotes[rev]
  const tag = st.tags.find((t) => t.name === rev)
  if (tag) return tag.sha
  const m = /^(.+?)~(\d+)$/.exec(rev)
  if (m) {
    let s = resolve(st, m[1])
    for (let i = 0; i < Number(m[2]) && s; i++) s = st.byId.get(s)?.parents[0] ?? null
    return s
  }
  const c = st.commits.find((x) => x.sha.startsWith(rev))
  return c?.sha ?? null
}

function refsFor(st: State, sha: string): GitCommit['refs'] {
  const out: GitCommit['refs'] = []
  if (st.detached === sha) out.push({ kind: 'head', name: 'HEAD' })
  for (const [b, s] of Object.entries(st.heads)) if (s === sha) out.push({ kind: 'branch', name: b })
  for (const [b, s] of Object.entries(st.remotes)) if (s === sha) out.push({ kind: 'remote', name: b })
  for (const t of st.tags) if (t.sha === sha) out.push({ kind: 'tag', name: t.name })
  return out
}

function toCommit(st: State, c: MockCommit): GitCommit {
  const head = resolve(st, 'HEAD')
  const refs = refsFor(st, c.sha)
  // put the checked-out branch first, like `HEAD -> main`
  refs.sort((a, b) => Number(b.kind === 'branch' && b.name === st.current) - Number(a.kind === 'branch' && a.name === st.current))
  return {
    sha: c.sha,
    shortSha: c.sha.slice(0, 7),
    parents: c.parents,
    author: c.author.name,
    email: c.author.email,
    date: c.date,
    committer: c.author.name,
    committed: c.date,
    subject: c.subject,
    refs,
    isHead: head === c.sha,
  }
}

function aheadBehind(st: State, a: string, b: string): [number, number] {
  const ra = reachable(st, [a])
  const rb = reachable(st, [b])
  let ahead = 0
  let behind = 0
  for (const s of ra) if (!rb.has(s)) ahead++
  for (const s of rb) if (!ra.has(s)) behind++
  return [ahead, behind]
}

function statusOf(st: State): GitStatus {
  const branch = st.detached ? '(detached)' : st.current ?? undefined
  const up = st.current ? st.upstream[st.current] : undefined
  const [ahead, behind] = up && st.current && st.remotes[up] ? aheadBehind(st, st.heads[st.current], st.remotes[up]) : [0, 0]
  const head = resolve(st, 'HEAD')
  const hc = head ? st.byId.get(head) : undefined
  return {
    gitInstalled: true,
    isRepo: true,
    branch,
    ahead,
    behind,
    hasUpstream: !!up,
    upstream: up,
    headOid: head ?? undefined,
    operation: st.operation,
    conflictedCount: st.unstaged.filter((f) => f.conflict).length,
    hasRemote: st.remoteList.length > 0,
    remoteUrl: st.remoteList[0]?.fetchUrl,
    dirtyCount: st.staged.length + st.unstaged.length + st.untracked.length,
    staged: clone(st.staged),
    unstaged: clone(st.unstaged),
    untracked: [...st.untracked],
    lastCommit: hc ? { hash: hc.sha.slice(0, 7), subject: hc.subject, author: hc.author.name, dateIso: new Date(hc.date).toISOString() } : undefined,
    fetchedAt: st.fetchedAt,
  }
}

function branchesOf(st: State): { local: GitBranch[]; remote: GitBranch[] } {
  const mk = (name: string, sha: string, isRemote: boolean): GitBranch => {
    const c = st.byId.get(sha)!
    const up = isRemote ? undefined : st.upstream[name]
    const [ahead, behind] = up && st.remotes[up] ? aheadBehind(st, sha, st.remotes[up]) : [0, 0]
    const [remote, ...rest] = name.split('/')
    return {
      name,
      fullRef: isRemote ? `refs/remotes/${name}` : `refs/heads/${name}`,
      sha,
      isCurrent: !isRemote && !st.detached && st.current === name,
      isRemote,
      remote: isRemote ? remote : undefined,
      branch: isRemote ? rest.join('/') : name,
      upstream: up,
      ahead,
      behind,
      gone: !!up && !st.remotes[up],
      date: c.date,
      author: c.author.name,
      subject: c.subject,
    }
  }
  return {
    local: Object.entries(st.heads).map(([n, s]) => mk(n, s, false)),
    remote: Object.entries(st.remotes).map(([n, s]) => mk(n, s, true)),
  }
}

function newCommit(st: State, subject: string, files: GitFileStat[], parents?: string[], body = ''): MockCommit {
  const head = resolve(st, 'HEAD')
  const c: MockCommit = { sha: hex(40), parents: parents ?? (head ? [head] : []), author: ME, date: Date.now(), subject, body, files }
  st.commits.push(c)
  st.byId.set(c.sha, c)
  if (st.detached) st.detached = c.sha
  else if (st.current) st.heads[st.current] = c.sha
  return c
}

function entryStat(f: GitFileEntry | string, st: State): GitFileStat {
  const path = typeof f === 'string' ? f : f.path
  const patch = st.patches[path]
  const adds = patch ? patch.split('\n').filter((l) => l.startsWith('+') && !l.startsWith('+++')).length : 3
  const dels = patch ? patch.split('\n').filter((l) => l.startsWith('-') && !l.startsWith('---')).length : 1
  const status = typeof f === 'string' ? 'A' : f.index === '.' ? f.worktree : f.index
  return { path, status: status === '?' ? 'A' : status, additions: adds, deletions: dels, binary: false }
}

// ------------------------------------------------------------------ the mock

let S: State | null = null
const state = () => (S ??= buildState())

export function attachGitMock<B extends object>(base: B): B & GitApi & Record<string, unknown> {
  const api: GitApi & Record<string, unknown> = {
    // status + the legacy git channels, kept consistent with the workspace state
    gitStatus: async () => {
      await delay(60)
      return statusOf(state())
    },
    gitStage: async (_id: string, paths: string[] | 'all') => api.gitOp(_id, paths === 'all' ? { type: 'stage', all: true } : { type: 'stage', paths }),
    gitUnstage: async (_id: string, paths: string[] | 'all') => api.gitOp(_id, paths === 'all' ? { type: 'unstage', all: true } : { type: 'unstage', paths }),
    gitCommit: async (_id: string, message: string) => api.gitOp(_id, { type: 'commit', message }),
    gitFetch: async (_id: string) => api.gitOp(_id, { type: 'fetch' }),
    gitPull: async (_id: string) => api.gitOp(_id, { type: 'pull' }),
    gitPush: async (_id: string) => api.gitOp(_id, { type: 'push' }),
    gitAddRemote: async (_id: string, url: string) => api.gitOp(_id, { type: 'addRemote', name: 'origin', url }),

    gitBranches: async () => {
      await delay()
      return ok(branchesOf(state()))
    },
    gitLog: async (_id, opts = {}) => {
      await delay(160)
      const st = state()
      const tips = opts.all
        ? [...Object.values(st.heads), ...Object.values(st.remotes), ...st.tags.map((t) => t.sha), ...(st.detached ? [st.detached] : [])]
        : [resolve(st, opts.ref || 'HEAD')].filter((x): x is string => !!x)
      const reach = reachable(st, tips)
      let list = st.commits.filter((c) => reach.has(c.sha)).reverse()
      if (opts.search) {
        const q = opts.search.toLowerCase()
        list = list.filter((c) => c.subject.toLowerCase().includes(q) || c.body.toLowerCase().includes(q))
      }
      if (opts.author) {
        const q = opts.author.toLowerCase()
        list = list.filter((c) => c.author.name.toLowerCase().includes(q) || c.author.email.includes(q))
      }
      if (opts.path) list = list.filter((c) => c.files.some((f) => f.path.includes(opts.path!)))
      const skip = opts.skip ?? 0
      const limit = opts.limit ?? 150
      const page = list.slice(skip, skip + limit)
      return ok({ commits: page.map((c) => toCommit(st, c)), hasMore: list.length > skip + limit })
    },
    gitCommitDetail: async (_id, rev) => {
      await delay()
      const st = state()
      const sha = resolve(st, rev)
      const c = sha ? st.byId.get(sha) : undefined
      if (!c) return fail(`fatal: bad revision '${rev}'`)
      const base = toCommit(st, c)
      // A merge shows what it brought in: the second parent's changes, one row per path.
      const files =
        c.parents.length > 1
          ? [...new Map(commitsBetween(st, c.parents[0], c.parents[1]).flatMap((x) => x.files).map((f) => [f.path, f])).values()].slice(0, 8)
          : c.files
      const detail: GitCommitDetail = {
        ...base,
        committerEmail: c.author.email,
        body: c.body,
        files,
        stats: { files: files.length, additions: files.reduce((s, f) => s + f.additions, 0), deletions: files.reduce((s, f) => s + f.deletions, 0) },
      }
      return ok(detail)
    },
    gitDiff: async (_id, req: GitDiffReq) => {
      await delay(90)
      const st = state()
      if (req.kind === 'worktree' || req.kind === 'index') {
        const p = st.patches[req.path]
        if (p) return ok({ patch: p, truncated: false })
        const e = [...st.staged, ...st.unstaged].find((f) => f.path === req.path)
        const status = e ? (req.kind === 'index' ? e.index : e.worktree) : 'A'
        return ok({ patch: fakePatch(req.path, status === '?' ? 'A' : status, 8, 3, req.path.length * 7), truncated: false })
      }
      if (req.kind === 'commit') {
        const sha = resolve(st, req.sha)
        const c = sha ? st.byId.get(sha) : undefined
        const files = c ? (c.files.length ? c.files : filesFor(2)) : []
        const sel = req.path ? files.filter((f) => f.path === req.path) : files
        const fallback: GitFileStat[] = req.path ? [{ path: req.path, status: 'M', additions: 6, deletions: 2, binary: false }] : []
        const list = sel.length ? sel : fallback
        return ok({ patch: list.map((f, i) => fakePatch(f.path, f.status, f.additions, f.deletions, parseInt((sha ?? 'a1').slice(0, 6), 16) + i, f.oldPath)).join(''), truncated: false })
      }
      if (req.kind === 'stash') {
        const s = st.stashes.find((x) => x.index === req.index)
        const files = (s?.files ?? []).filter((f) => !req.path || f.path === req.path)
        return ok({ patch: files.map((f, i) => fakePatch(f.path, f.status, f.additions, f.deletions, 900 + i)).join(''), truncated: false })
      }
      const a = resolve(st, req.from)
      const b = resolve(st, req.to)
      if (!a || !b) return fail('fatal: ambiguous argument')
      const map = new Map<string, GitFileStat>()
      for (const c of commitsBetween(st, a, b)) for (const f of c.files) map.set(f.path, f)
      const files = [...map.values()].filter((f) => !req.path || f.path === req.path)
      return ok({ patch: files.map((f, i) => fakePatch(f.path, f.status, f.additions, f.deletions, 77 + i)).join(''), truncated: false })
    },
    gitCompare: async (_id, base, head) => {
      await delay(150)
      const st = state()
      const a = resolve(st, base)
      const b = resolve(st, head)
      if (!a || !b) return fail(`fatal: ambiguous argument '${base}...${head}'`)
      const [ahead, behind] = aheadBehind(st, b, a)
      const commits = commitsBetween(st, a, b)
      const map = new Map<string, GitFileStat>()
      for (const c of commits) for (const f of c.files) map.set(f.path, f)
      const files = [...map.values()]
      return ok({
        base,
        head,
        ahead,
        behind,
        mergeBase: a,
        commits: commits.map((c) => toCommit(st, c)),
        files,
        stats: { files: files.length, additions: files.reduce((s, f) => s + f.additions, 0), deletions: files.reduce((s, f) => s + f.deletions, 0) },
      })
    },
    gitStashes: async () => {
      await delay()
      return ok(state().stashes.map(({ files: _f, ...s }) => s))
    },
    gitStashFiles: async (_id, index) => {
      const s = state().stashes.find((x) => x.index === index)
      if (!s) return fail(`stash@{${index}} does not exist`)
      return ok({ files: s.files, stats: { files: s.files.length, additions: s.files.reduce((a, f) => a + f.additions, 0), deletions: s.files.reduce((a, f) => a + f.deletions, 0) } })
    },
    gitTags: async () => ok(clone(state().tags)),
    gitRemotes: async () => ok(clone(state().remoteList)),
    gitConfig: async () => ok(clone(state().config)),
    gitReadIgnore: async () => ok({ path: 'C:\\dev\\my-next-app\\.gitignore', content: state().ignore, exists: true }),
    gitWriteIgnore: async (_id, content) => {
      state().ignore = content
      return ok({ path: 'C:\\dev\\my-next-app\\.gitignore' })
    },
    gitOp: async (_id, op: GitOp) => {
      await delay(op.type === 'fetch' || op.type === 'pull' || op.type === 'push' ? 700 : 180)
      return runMockOp(state(), op)
    },

    // ---------------------------------------------------------------- GitHub
    ghStatus: async () => {
      await delay(200)
      const s: GhStatus = {
        installed: true,
        version: 'gh version 2.97.0 (2026-07-31)',
        authenticated: true,
        login: ME.login,
        host: 'github.com',
        accounts: [{ host: 'github.com', login: ME.login, active: true, state: 'success', scopes: 'gist, read:org, repo, workflow', tokenSource: 'keyring', gitProtocol: 'https' }],
        repo: { host: 'github.com', owner: 'example', name: 'my-next-app', slug: 'example/my-next-app', url: 'https://github.com/example/my-next-app', remote: 'origin' },
      }
      return ok(s)
    },
    ghRepo: async () => {
      await delay(250)
      const st = state()
      const info: GhRepoInfo = {
        nameWithOwner: 'example/my-next-app',
        name: 'my-next-app',
        owner: { login: 'example' },
        description: 'A Next.js dashboard for local dev projects — runs, monitors and ships them.',
        url: 'https://github.com/example/my-next-app',
        homepageUrl: 'https://example.com',
        isPrivate: false,
        visibility: 'PUBLIC',
        isFork: false,
        defaultBranchRef: { name: 'main' },
        stargazerCount: 1284,
        forkCount: 96,
        watchers: { totalCount: 41 },
        primaryLanguage: { name: 'TypeScript' },
        licenseInfo: { name: 'MIT License', spdxId: 'MIT' },
        pushedAt: iso(50 * 60_000),
        createdAt: iso(400 * 86400_000),
        diskUsage: 18_240,
        viewerPermission: 'ADMIN',
        viewerHasStarred: true,
        squashMergeAllowed: true,
        mergeCommitAllowed: true,
        rebaseMergeAllowed: true,
        deleteBranchOnMerge: true,
        viewerDefaultMergeMethod: 'SQUASH',
        hasIssuesEnabled: true,
        hasWikiEnabled: false,
        hasDiscussionsEnabled: true,
        repositoryTopics: [{ name: 'nextjs' }, { name: 'dashboard' }, { name: 'developer-tools' }, { name: 'tauri' }],
        latestRelease: { name: 'v0.3.2', tagName: 'v0.3.2', url: 'https://github.com/example/my-next-app/releases/tag/v0.3.2', publishedAt: iso(4 * 86400_000) },
        issues: { totalCount: st.issues.filter((i) => i.state === 'OPEN').length },
        pullRequests: { totalCount: st.prs.filter((p) => p.state === 'OPEN').length },
      }
      return ok(info)
    },
    ghRepoMeta: async () => {
      await delay(200)
      const meta: GhRepoMeta = {
        assignableUsers: PEOPLE.map((p) => ({ login: p.login, name: p.name })),
        labels: [
          { name: 'bug', color: 'd73a4a', description: "Something isn't working" },
          { name: 'enhancement', color: 'a2eeef', description: 'New feature or request' },
          { name: 'ui', color: '7057ff' },
          { name: 'dependencies', color: '0366d6' },
          { name: 'documentation', color: '0075ca' },
          { name: 'good first issue', color: '7057ff' },
        ],
        pullRequestTemplates: [
          { filename: 'pull_request_template.md', body: '## What\n\n\n## Why\n\n\n## How to test\n- [ ] \n\n## Screenshots\n' },
        ],
        milestones: [{ title: 'v0.4' }, { title: 'v0.5' }],
      }
      return ok(meta)
    },
    ghPrs: async (_id, opts = {}) => {
      await delay(260)
      let list = state().prs
      const s = opts.state ?? 'open'
      if (s !== 'all') list = list.filter((p) => p.state === s.toUpperCase())
      if (opts.filter === 'mine') list = list.filter((p) => p.author.login === ME.login)
      if (opts.filter === 'review') list = list.filter((p) => p.reviewRequests?.some((r) => r.login === ME.login))
      if (opts.filter === 'assigned') list = list.filter((p) => p.assignees?.some((a) => a.login === ME.login))
      if (opts.search) {
        const q = opts.search.toLowerCase()
        list = list.filter((p) => p.title.toLowerCase().includes(q) || String(p.number).includes(q) || p.headRefName.includes(q))
      }
      if (opts.head) list = list.filter((p) => p.headRefName === opts.head)
      return ok(clone([...list].sort((a, b) => b.number - a.number)))
    },
    ghPr: async (_id, number) => {
      await delay(260)
      const p = state().prs.find((x) => x.number === number)
      return p ? ok(clone(p)) : fail(`no pull requests found for #${number}`)
    },
    ghPrDiff: async (_id, number) => {
      await delay(200)
      const p = state().prs.find((x) => x.number === number)
      if (!p) return fail('not found')
      const patch = (p.files ?? []).map((f, i) => fakePatch(f.path, f.changeType === 'ADDED' ? 'A' : f.changeType === 'DELETED' ? 'D' : 'M', f.additions, f.deletions, number * 31 + i)).join('')
      return ok({ patch, truncated: false })
    },
    ghRuns: async (_id, opts = {}) => {
      await delay(220)
      const list = state().runs.filter((r) => !opts.branch || r.headBranch === opts.branch)
      return ok(clone(list))
    },
    ghIssues: async (_id, opts = {}) => {
      await delay(220)
      let list = state().issues
      const s = opts.state ?? 'open'
      if (s !== 'all') list = list.filter((i) => i.state === s.toUpperCase())
      if (opts.filter === 'mine') list = list.filter((i) => i.author.login === ME.login)
      if (opts.filter === 'assigned') list = list.filter((i) => i.assignees.some((a) => a.login === ME.login))
      if (opts.search) {
        const q = opts.search.toLowerCase()
        list = list.filter((i) => i.title.toLowerCase().includes(q) || String(i.number).includes(q))
      }
      return ok(clone(list))
    },
    ghOp: async (_id, op: GhOp) => {
      await delay(500)
      return runMockGhOp(state(), op)
    },
  }
  return { ...base, ...api }
}

// ------------------------------------------------------------------ mock mutations

function runMockOp(st: State, op: GitOp): GitActionResult {
  const cmd = `git ${op.type}`
  switch (op.type) {
    case 'stage': {
      const all = op.all || !op.paths?.length
      const want = (p: string) => all || op.paths!.includes(p)
      for (const f of st.unstaged.filter((f) => want(f.path))) {
        if (f.conflict) continue
        st.staged = st.staged.filter((x) => x.path !== f.path)
        st.staged.push({ path: f.path, index: f.worktree, worktree: '.' })
      }
      for (const f of st.unstaged.filter((f) => want(f.path) && f.conflict)) {
        st.staged.push({ path: f.path, index: 'M', worktree: '.' })
      }
      st.unstaged = st.unstaged.filter((f) => !want(f.path))
      for (const p of st.untracked.filter(want)) st.staged.push({ path: p, index: 'A', worktree: '.' })
      st.untracked = st.untracked.filter((p) => !want(p))
      if (st.operation === 'merge' && !st.unstaged.some((f) => f.conflict)) st.operation = st.operation // ready to continue
      return done(all ? 'git add -A' : `git add -- ${op.paths!.join(' ')}`)
    }
    case 'unstage': {
      const all = op.all || !op.paths?.length
      const want = (p: string) => all || op.paths!.includes(p)
      for (const f of st.staged.filter((f) => want(f.path))) {
        if (f.index === 'A') st.untracked.push(f.path)
        else if (!st.unstaged.some((u) => u.path === f.path)) st.unstaged.push({ path: f.path, index: '.', worktree: f.index })
      }
      st.staged = st.staged.filter((f) => !want(f.path))
      return done(all ? 'git reset -q HEAD' : `git reset -q HEAD -- ${op.paths!.join(' ')}`)
    }
    case 'discard': {
      st.unstaged = st.unstaged.filter((f) => !op.paths?.includes(f.path))
      st.untracked = st.untracked.filter((p) => !op.untracked?.includes(p))
      return done(`git checkout -q -- ${(op.paths ?? []).join(' ')}`, 'Changes discarded.')
    }
    case 'discardAll':
      st.unstaged = []
      st.untracked = []
      if (op.includeStaged) st.staged = []
      return done(op.includeStaged ? 'git reset --hard -q\ngit clean -f -d -q' : 'git checkout -q -- .\ngit clean -f -d -q')
    case 'applyPatch': {
      const path = /^\+\+\+ b\/(.+)$/m.exec(op.patch)?.[1] ?? /^--- a\/(.+)$/m.exec(op.patch)?.[1]
      if (!path) return nope('git apply', 'error: no valid patches in input')
      if (op.cached && !op.reverse) {
        if (!st.staged.some((f) => f.path === path)) st.staged.push({ path, index: 'M', worktree: '.' })
      } else if (op.cached && op.reverse) {
        if (!st.unstaged.some((f) => f.path === path)) st.unstaged.push({ path, index: '.', worktree: 'M' })
      } else if (op.reverse) {
        // discard a hunk — drop the file from the list once its patch is gone
        const hunks = (st.patches[path] ?? '').split('\n@@').length - 1
        if (hunks <= 1) st.unstaged = st.unstaged.filter((f) => f.path !== path)
      }
      return done(`git apply --recount --whitespace=nowarn${op.cached ? ' --cached' : ''}${op.reverse ? ' --reverse' : ''} <hunk>`)
    }
    case 'commit': {
      if (!op.message.trim() && !op.amend) return nope('git commit', 'Commit message is required.')
      if (!st.staged.length && !op.amend && !op.allowEmpty) return nope('git commit', 'nothing to commit, working tree clean')
      const files = st.staged.map((f) => entryStat(f, st))
      if (op.amend) {
        const head = resolve(st, 'HEAD')!
        const prev = st.byId.get(head)!
        const c = newCommit(st, op.message.trim() || prev.subject, [...prev.files, ...files], prev.parents, op.body ?? prev.body)
        st.staged = []
        return done(`git commit${op.message ? ` -m "${op.message}"` : ' --no-edit'} --amend`, `[${st.current} ${c.sha.slice(0, 7)}] ${c.subject}`)
      }
      const c = newCommit(st, op.message.trim(), files, undefined, op.body ?? '')
      st.staged = []
      if (st.operation === 'merge' || st.operation === 'cherry-pick' || st.operation === 'revert') st.operation = undefined
      return done(
        `git commit -m "${op.message.trim()}"${op.body ? ' -m "…"' : ''}${op.signoff ? ' --signoff' : ''}${op.noVerify ? ' --no-verify' : ''}`,
        `[${st.current ?? 'HEAD'} ${c.sha.slice(0, 7)}] ${c.subject}\n ${files.length} file${files.length === 1 ? '' : 's'} changed`,
      )
    }
    case 'undoLastCommit': {
      const head = resolve(st, 'HEAD')
      const c = head ? st.byId.get(head) : undefined
      if (!c || !c.parents.length) return nope('git reset --soft HEAD~1', 'There is no commit to undo.')
      if (st.current) st.heads[st.current] = c.parents[0]
      for (const f of c.files) if (!st.staged.some((s) => s.path === f.path)) st.staged.push({ path: f.path, index: f.status, worktree: '.' })
      return done('git reset --soft HEAD~1', 'Last commit undone — its changes are staged.')
    }
    case 'checkout':
    case 'checkoutRemote':
    case 'checkoutDetached': {
      const dirty = st.unstaged.length > 0
      const mode = op.mode ?? 'carry'
      let target: string
      let detached: string | null = null
      if (op.type === 'checkout') target = op.branch
      else if (op.type === 'checkoutRemote') {
        target = op.localName || op.remoteBranch.split('/').slice(1).join('/')
        if (!st.heads[target]) {
          st.heads[target] = st.remotes[op.remoteBranch]
          st.upstream[target] = op.remoteBranch
        }
      } else {
        const sha = resolve(st, op.rev)
        if (!sha) return nope(`git switch --detach ${op.rev}`, `fatal: invalid reference: ${op.rev}`)
        detached = sha
        target = sha.slice(0, 7)
      }
      if (!detached && !st.heads[target]) return nope(`git switch ${target}`, `fatal: invalid reference: ${target}`)
      if (dirty && mode === 'carry' && target !== st.current && target === 'fix/env-parser') {
        return nope(
          `git switch ${target}`,
          `error: Your local changes to the following files would be overwritten by checkout:\n\t${st.unstaged.map((f) => f.path).join('\n\t')}\nPlease commit your changes or stash them before you switch branches.\nAborting`,
        )
      }
      const cmds: string[] = []
      if (mode === 'stash' && (st.unstaged.length || st.untracked.length || st.staged.length)) {
        const files = [...st.staged, ...st.unstaged].map((f) => entryStat(f, st)).concat(st.untracked.map((p) => ({ ...entryStat(p, st), untracked: true })))
        st.stashes = [{ index: 0, ref: 'stash@{0}', sha: hex(40), message: `DevFlow: auto-stash before switching to ${target}`, branch: st.current ?? undefined, date: Date.now(), files }, ...st.stashes].map((s, i) => ({ ...s, index: i, ref: `stash@{${i}}` }))
        st.staged = []
        st.unstaged = []
        st.untracked = []
        cmds.push(`git stash push --include-untracked -m "DevFlow: auto-stash before switching to ${target}"`)
      }
      if (mode === 'force') {
        st.unstaged = []
        st.staged = []
      }
      if (detached) {
        st.detached = detached
        st.current = null
        cmds.push(`git switch --detach ${target}`)
        return done(cmds.join('\n'), `HEAD is now at ${target}`)
      }
      st.detached = null
      st.current = target
      cmds.push(op.type === 'checkoutRemote' ? `git switch -c ${target} --track ${op.remoteBranch}` : `git switch${mode === 'force' ? ' --discard-changes' : ''} ${target}`)
      return done(cmds.join('\n'), `Switched to branch '${target}'`)
    }
    case 'createBranch': {
      if (!/^[\w./-]+$/.test(op.name) || op.name.startsWith('-') || op.name.endsWith('/') || op.name.includes('..'))
        return nope(`git check-ref-format --branch ${op.name}`, `"${op.name}" is not a valid branch name.`)
      if (st.heads[op.name]) return nope(`git branch ${op.name}`, `fatal: a branch named '${op.name}' already exists`)
      const sha = resolve(st, op.start || 'HEAD')
      if (!sha) return nope(`git branch ${op.name} ${op.start}`, `fatal: not a valid object name: '${op.start}'`)
      st.heads[op.name] = sha
      if (op.start && st.remotes[op.start]) st.upstream[op.name] = op.start
      if (op.checkout) {
        st.current = op.name
        st.detached = null
      }
      return done(op.checkout ? `git switch -c ${op.name}${op.start ? ` ${op.start}` : ''}` : `git branch ${op.name}${op.start ? ` ${op.start}` : ''}`, op.checkout ? `Switched to a new branch '${op.name}'` : '')
    }
    case 'renameBranch': {
      if (!st.heads[op.from]) return nope(`git branch -m ${op.from} ${op.to}`, `error: refname refs/heads/${op.from} not found`)
      st.heads[op.to] = st.heads[op.from]
      delete st.heads[op.from]
      if (st.upstream[op.from]) {
        st.upstream[op.to] = st.upstream[op.from]
        delete st.upstream[op.from]
      }
      if (st.current === op.from) st.current = op.to
      return done(`git branch -m ${op.from} ${op.to}`)
    }
    case 'deleteBranch': {
      if (st.current === op.name) return nope(`git branch -d ${op.name}`, `error: cannot delete branch '${op.name}' used by worktree`)
      const sha = st.heads[op.name]
      if (!sha) return nope(`git branch -d ${op.name}`, `error: branch '${op.name}' not found`)
      if (!op.force && st.current && !reachable(st, [st.heads[st.current]]).has(sha))
        return nope(`git branch -d ${op.name}`, `error: the branch '${op.name}' is not fully merged.\nIf you are sure you want to delete it, run 'git branch -D ${op.name}'`)
      delete st.heads[op.name]
      delete st.upstream[op.name]
      return done(`git branch ${op.force ? '-D' : '-d'} ${op.name}`, `Deleted branch ${op.name} (was ${sha.slice(0, 7)}).`)
    }
    case 'deleteRemoteBranch':
      delete st.remotes[`${op.remote}/${op.branch}`]
      return done(`git push ${op.remote} --delete ${op.branch}`, `To https://github.com/example/my-next-app.git\n - [deleted]         ${op.branch}`)
    case 'setUpstream':
      if (op.upstream) st.upstream[op.branch] = op.upstream
      else delete st.upstream[op.branch]
      return done(op.upstream ? `git branch --set-upstream-to=${op.upstream} ${op.branch}` : `git branch --unset-upstream ${op.branch}`)
    case 'merge': {
      const sha = resolve(st, op.rev)
      const head = resolve(st, 'HEAD')
      if (!sha || !head) return nope(`git merge ${op.rev}`, `merge: ${op.rev} - not something we can merge`)
      if (reachable(st, [head]).has(sha)) return done(`git merge ${op.rev}`, 'Already up to date.')
      if (op.rev === 'fix/env-parser') {
        st.operation = 'merge'
        st.unstaged.push({ path: 'src/lib/env.ts', index: 'U', worktree: 'U', conflict: 'UU' })
        return nope(`git merge ${op.rev}`, 'Auto-merging src/lib/env.ts\nCONFLICT (content): Merge conflict in src/lib/env.ts\nAutomatic merge failed; fix conflicts and then commit the result.')
      }
      const ff = reachable(st, [sha]).has(head)
      if (ff && op.strategy !== 'noFf' && op.strategy !== 'squash') {
        if (st.current) st.heads[st.current] = sha
        return done(`git merge ${op.rev}`, `Updating ${head.slice(0, 7)}..${sha.slice(0, 7)}\nFast-forward`)
      }
      if (op.strategy === 'ffOnly') return nope(`git merge --ff-only ${op.rev}`, 'fatal: Not possible to fast-forward, aborting.')
      if (op.strategy === 'squash') {
        for (const c of commitsBetween(st, head, sha)) for (const f of c.files) if (!st.staged.some((s) => s.path === f.path)) st.staged.push({ path: f.path, index: f.status, worktree: '.' })
        return done(`git merge --squash ${op.rev}`, 'Squash commit -- not updating HEAD')
      }
      newCommit(st, op.message || `Merge branch '${op.rev}' into ${st.current}`, [], [head, sha])
      return done(`git merge${op.strategy === 'noFf' ? ' --no-ff' : ''} ${op.rev}`, "Merge made by the 'ort' strategy.")
    }
    case 'rebase': {
      const onto = resolve(st, op.onto)
      const head = resolve(st, 'HEAD')
      if (!onto || !head || !st.current) return nope(`git rebase ${op.onto}`, 'fatal: invalid upstream')
      const mine = commitsBetween(st, onto, head).reverse()
      let tip = onto
      for (const c of mine) {
        const n: MockCommit = { ...c, sha: hex(40), parents: [tip] }
        st.commits.push(n)
        st.byId.set(n.sha, n)
        tip = n.sha
      }
      st.heads[st.current] = tip
      return done(`git rebase ${op.autostash ? '--autostash ' : ''}${op.onto}`, `Successfully rebased and updated refs/heads/${st.current}.`)
    }
    case 'continueOp':
      if (st.unstaged.some((f) => f.conflict)) return nope(`git ${op.op} --continue`, 'error: Committing is not possible because you have unmerged files.\nhint: Fix them up in the work tree, and then use git add/rm <file>')
      if (op.op === 'merge') {
        const head = resolve(st, 'HEAD')!
        newCommit(st, `Merge branch 'fix/env-parser' into ${st.current}`, st.staged.map((f) => entryStat(f, st)), [head, st.heads['fix/env-parser']])
        st.staged = []
      }
      st.operation = undefined
      return done(`git ${op.op} --continue`)
    case 'abortOp':
      st.operation = undefined
      st.unstaged = st.unstaged.filter((f) => !f.conflict)
      st.staged = st.staged.filter((f) => f.path !== 'src/lib/env.ts')
      return done(`git ${op.op} --abort`)
    case 'skipOp':
      st.operation = undefined
      return done(`git ${op.op} --skip`)
    case 'cherryPick': {
      for (const r of op.revs) {
        const c = st.byId.get(resolve(st, r) ?? '')
        if (c) newCommit(st, c.subject, c.files, undefined, `${c.body}\n\n(cherry picked from commit ${c.sha})`.trim())
      }
      return done(`git cherry-pick ${op.revs.map((r) => r.slice(0, 7)).join(' ')}`)
    }
    case 'revert': {
      const c = st.byId.get(resolve(st, op.rev) ?? '')
      if (!c) return nope(`git revert ${op.rev}`, 'fatal: bad revision')
      newCommit(st, `Revert "${c.subject}"`, c.files.map((f) => ({ ...f, additions: f.deletions, deletions: f.additions })), undefined, `This reverts commit ${c.sha}.`)
      return done(`git revert --no-edit ${op.rev.slice(0, 7)}`)
    }
    case 'reset': {
      const sha = resolve(st, op.rev)
      if (!sha) return nope(`git reset --${op.mode} ${op.rev}`, 'fatal: ambiguous argument')
      if (st.current) st.heads[st.current] = sha
      else st.detached = sha
      if (op.mode === 'hard') {
        st.staged = []
        st.unstaged = []
      }
      return done(`git reset --${op.mode} ${op.rev.slice(0, 12)}`, `HEAD is now at ${sha.slice(0, 7)}`)
    }
    case 'stashPush': {
      const take = (p: string) => !op.paths?.length || op.paths.includes(p)
      const staged = op.keepIndex ? [] : st.staged.filter((f) => take(f.path))
      const unstaged = op.staged ? [] : st.unstaged.filter((f) => take(f.path))
      const untracked = op.includeUntracked && !op.staged ? st.untracked.filter(take) : []
      const files = [...staged, ...unstaged].map((f) => entryStat(f, st)).concat(untracked.map((p) => ({ ...entryStat(p, st), untracked: true })))
      if (!files.length) return nope('git stash push', 'No local changes to stash.')
      st.staged = st.staged.filter((f) => !staged.includes(f))
      st.unstaged = st.unstaged.filter((f) => !unstaged.includes(f))
      st.untracked = st.untracked.filter((p) => !untracked.includes(p))
      const message = op.message?.trim() || `WIP on ${st.current}: ${resolve(st, 'HEAD')?.slice(0, 7)} ${st.byId.get(resolve(st, 'HEAD')!)?.subject}`
      st.stashes = [{ index: 0, ref: 'stash@{0}', sha: hex(40), message, branch: st.current ?? undefined, date: Date.now(), files }, ...st.stashes].map((s, i) => ({ ...s, index: i, ref: `stash@{${i}}` }))
      return done(`git stash push${op.includeUntracked ? ' --include-untracked' : ''}${op.keepIndex ? ' --keep-index' : ''}${op.message ? ` -m "${op.message}"` : ''}`, `Saved working directory and index state ${message}`)
    }
    case 'stashApply':
    case 'stashDrop':
    case 'stashBranch': {
      const s = st.stashes.find((x) => x.index === op.index)
      if (!s) return nope(`git stash ${op.type}`, `error: stash@{${op.index}} is not a valid reference`)
      if (op.type !== 'stashDrop') {
        for (const f of s.files) {
          if (f.untracked) {
            if (!st.untracked.includes(f.path)) st.untracked.push(f.path)
          } else if (!st.unstaged.some((u) => u.path === f.path)) st.unstaged.push({ path: f.path, index: '.', worktree: f.status === 'A' ? 'M' : f.status })
        }
        if (op.type === 'stashBranch') {
          st.heads[op.name] = resolve(st, 'HEAD')!
          st.current = op.name
        }
      }
      const drop = op.type === 'stashDrop' || op.type === 'stashBranch' || (op.type === 'stashApply' && op.pop)
      if (drop) st.stashes = st.stashes.filter((x) => x !== s).map((x, i) => ({ ...x, index: i, ref: `stash@{${i}}` }))
      const verb = op.type === 'stashDrop' ? 'drop' : op.type === 'stashBranch' ? `branch ${op.name}` : op.pop ? 'pop' : 'apply'
      return done(`git stash ${verb} stash@{${op.index}}`, op.type === 'stashDrop' ? `Dropped stash@{${op.index}} (${s.sha.slice(0, 7)})` : '')
    }
    case 'createTag': {
      if (st.tags.some((t) => t.name === op.name)) return nope(`git tag ${op.name}`, `fatal: tag '${op.name}' already exists`)
      const sha = resolve(st, op.rev || 'HEAD')
      if (!sha) return nope(`git tag ${op.name}`, 'fatal: Failed to resolve')
      st.tags.unshift({ name: op.name, sha, annotated: !!op.message, date: Date.now(), subject: op.message || st.byId.get(sha)!.subject, tagger: op.message ? ME.name : undefined })
      return done(op.message ? `git tag -a ${op.name} -m "${op.message}"${op.rev ? ` ${op.rev.slice(0, 7)}` : ''}` : `git tag ${op.name}${op.rev ? ` ${op.rev.slice(0, 7)}` : ''}`)
    }
    case 'deleteTag':
      st.tags = st.tags.filter((t) => t.name !== op.name)
      return done(`git tag -d ${op.name}`, `Deleted tag '${op.name}'`)
    case 'pushTag':
    case 'pushTags':
    case 'deleteRemoteTag':
      return done(op.type === 'pushTags' ? `git push ${op.remote} --tags` : op.type === 'pushTag' ? `git push ${op.remote} refs/tags/${op.name}` : `git push ${op.remote} --delete refs/tags/${op.name}`, 'To https://github.com/example/my-next-app.git\n * [new tag]         done')
    case 'fetch':
      st.fetchedAt = Date.now()
      return done(`git fetch${op.all ? ' --all' : ''}${op.prune ? ' --prune' : ''}${op.tags ? ' --tags' : ''}${op.remote ? ` ${op.remote}` : ''}`, 'From https://github.com/example/my-next-app\n   a1b2c3d..e4f5a6b  main       -> origin/main')
    case 'pull': {
      if (!st.current) return nope('git pull', 'You are not currently on a branch.')
      const up = st.upstream[st.current]
      if (!up) return nope('git pull', 'There is no tracking information for the current branch.')
      const [, behind] = aheadBehind(st, st.heads[st.current], st.remotes[up])
      if (behind > 0) st.heads[st.current] = st.remotes[up]
      st.fetchedAt = Date.now()
      return done(`git pull${op.mode === 'rebase' ? ' --rebase' : op.mode === 'ffOnly' ? ' --ff-only' : op.mode === 'merge' ? ' --no-rebase' : ''}`, behind > 0 ? 'Fast-forward' : 'Already up to date.')
    }
    case 'push': {
      const b = op.branch || st.current
      if (!b) return nope('git push', 'fatal: You are not currently on a branch.')
      const remote = op.remote || 'origin'
      const up = st.upstream[b] ?? `${remote}/${b}`
      st.remotes[up] = st.heads[b]
      st.upstream[b] = up
      return done(
        `git push${op.force === 'lease' ? ' --force-with-lease' : op.force === 'force' ? ' --force' : ''}${op.followTags ? ' --follow-tags' : ''}${!op.branch && st.upstream[b] ? '' : ` -u ${remote} HEAD`}`,
        `To https://github.com/example/my-next-app.git\n   ${hex(7)}..${st.heads[b].slice(0, 7)}  ${b} -> ${b}`,
      )
    }
    case 'addRemote':
      if (st.remoteList.some((r) => r.name === op.name)) return nope(`git remote add ${op.name} ${op.url}`, `error: remote ${op.name} already exists.`)
      if (!/^(https?:\/\/|git@|ssh:\/\/)/i.test(op.url)) return nope('git remote add', 'Enter a valid git URL (https://…, git@…, or ssh://…).')
      st.remoteList.push({ name: op.name, fetchUrl: op.url, pushUrl: op.url, ...(op.url.includes('github') ? { github: { host: 'github.com', owner: op.url.split('/').slice(-2)[0].replace(/^.*:/, ''), name: op.url.split('/').pop()!.replace(/\.git$/, '') } } : {}) })
      return done(`git remote add ${op.name} ${op.url}`)
    case 'removeRemote':
      st.remoteList = st.remoteList.filter((r) => r.name !== op.name)
      return done(`git remote remove ${op.name}`)
    case 'renameRemote':
      st.remoteList = st.remoteList.map((r) => (r.name === op.from ? { ...r, name: op.to } : r))
      return done(`git remote rename ${op.from} ${op.to}`)
    case 'setRemoteUrl':
      st.remoteList = st.remoteList.map((r) => (r.name === op.name ? { ...r, ...(op.push ? { pushUrl: op.url } : { fetchUrl: op.url, pushUrl: r.pushUrl === r.fetchUrl ? op.url : r.pushUrl }) } : r))
      return done(`git remote set-url${op.push ? ' --push' : ''} ${op.name} ${op.url}`)
    case 'setConfig': {
      const scope = op.global ? st.config.global : st.config.local
      if (op.value) scope[op.key] = op.value
      else delete scope[op.key]
      return done(`git config ${op.global ? '--global' : '--local'} ${op.value ? `${op.key} "${op.value}"` : `--unset ${op.key}`}`)
    }
    case 'resolve':
      st.unstaged = st.unstaged.filter((f) => f.path !== op.path)
      st.staged.push({ path: op.path, index: 'M', worktree: '.' })
      return done(`git checkout --${op.side} -- ${op.path}\ngit add -- ${op.path}`)
    case 'addIgnore':
      if (st.ignore.split('\n').some((l) => l.trim() === op.pattern.trim())) return done(`echo ${op.pattern} >> .gitignore`, `${op.pattern} is already in .gitignore`)
      st.ignore = `${st.ignore.replace(/\n?$/, '\n')}${op.pattern}\n`
      st.untracked = st.untracked.filter((p) => p !== op.pattern && !p.startsWith(op.pattern.replace(/\/$/, '') + '/'))
      return done(`echo ${op.pattern} >> .gitignore`, `Added ${op.pattern} to .gitignore`)
    default:
      return done(cmd, 'Simulated in the browser preview.')
  }
}

function runMockGhOp(st: State, op: GhOp): GitActionResult {
  const find = (n: number) => st.prs.find((p) => p.number === n)
  switch (op.type) {
    case 'prCreate': {
      const number = st.nextPr++
      const sha = st.heads[op.head] ?? st.remotes[`origin/${op.head}`]
      const files = sha ? [...new Map(commitsBetween(st, st.heads[op.base] ?? st.remotes['origin/main'], sha).flatMap((c) => c.files).map((f) => [f.path, f])).values()] : []
      const pr: GhPullRequestDetail = {
        number,
        title: op.title,
        state: 'OPEN',
        isDraft: !!op.draft,
        author: user(ME),
        headRefName: op.head,
        baseRefName: op.base,
        createdAt: iso(0),
        updatedAt: iso(0),
        url: `https://github.com/example/my-next-app/pull/${number}`,
        reviewDecision: 'REVIEW_REQUIRED',
        labels: (op.labels ?? []).map((name) => ({ name, color: name === 'bug' ? 'd73a4a' : 'a2eeef' })),
        additions: files.reduce((s, f) => s + f.additions, 0),
        deletions: files.reduce((s, f) => s + f.deletions, 0),
        changedFiles: files.length,
        statusCheckRollup: checks('running'),
        reviewRequests: (op.reviewers ?? []).map((login) => ({ login })),
        assignees: (op.assignees ?? []).map((login) => ({ login })),
        mergeable: 'MERGEABLE',
        body: op.body ?? '',
        comments: [],
        reviews: [],
        latestReviews: [],
        commits: sha ? commitsBetween(st, st.remotes['origin/main'], sha).map((c) => ({ oid: c.sha, messageHeadline: c.subject, authoredDate: new Date(c.date).toISOString(), authors: [{ login: c.author.login, name: c.author.name }] })) : [],
        files: files.map((f) => ({ path: f.path, additions: f.additions, deletions: f.deletions, changeType: 'MODIFIED' })),
      }
      st.prs.unshift(pr)
      return done(`gh pr create -R example/my-next-app --base ${op.base} --head ${op.head} --title "${op.title}"${op.draft ? ' --draft' : ''}`, pr.url)
    }
    case 'prCheckout': {
      const p = find(op.number)
      if (!p) return nope(`gh pr checkout ${op.number}`, 'not found')
      if (!st.heads[p.headRefName]) {
        st.heads[p.headRefName] = st.remotes[`origin/${p.headRefName}`] ?? st.heads.main
        st.upstream[p.headRefName] = `origin/${p.headRefName}`
      }
      st.current = p.headRefName
      st.detached = null
      return done(`gh pr checkout ${op.number} -R example/my-next-app`, `Switched to branch '${p.headRefName}'`)
    }
    case 'prMerge': {
      const p = find(op.number)
      if (!p) return nope('gh pr merge', 'not found')
      if (p.mergeable === 'CONFLICTING') return nope(`gh pr merge ${op.number} --${op.method}`, `X Pull request example/my-next-app#${op.number} is not mergeable: the merge commit cannot be cleanly created.`)
      if (op.auto) {
        p.autoMergeRequest = { mergeMethod: op.method.toUpperCase(), enabledAt: iso(0) }
        return done(`gh pr merge ${op.number} --${op.method} --auto`, `✓ Pull request example/my-next-app#${op.number} will be automatically merged via ${op.method} when all requirements are met`)
      }
      p.state = 'MERGED'
      p.mergedAt = iso(0)
      p.mergedBy = user(ME)
      return done(`gh pr merge ${op.number} -R example/my-next-app --${op.method}${op.deleteBranch ? ' --delete-branch' : ''}`, `✓ ${op.method === 'squash' ? 'Squashed and merged' : op.method === 'rebase' ? 'Rebased and merged' : 'Merged'} pull request example/my-next-app#${op.number} (${p.title})`)
    }
    case 'prReview': {
      const p = find(op.number)
      if (!p) return nope('gh pr review', 'not found')
      const state = op.event === 'approve' ? 'APPROVED' : op.event === 'requestChanges' ? 'CHANGES_REQUESTED' : 'COMMENTED'
      const r = { author: user(ME), body: op.body ?? '', state, submittedAt: iso(0) }
      p.reviews = [...(p.reviews ?? []), r]
      p.latestReviews = [...(p.latestReviews ?? []).filter((x) => x.author.login !== ME.login), r]
      if (state !== 'COMMENTED') p.reviewDecision = state as GhPullRequestDetail['reviewDecision']
      p.reviewRequests = (p.reviewRequests ?? []).filter((x) => x.login !== ME.login)
      return done(`gh pr review ${op.number} --${op.event === 'requestChanges' ? 'request-changes' : op.event}`, `✓ ${state === 'APPROVED' ? 'Approved' : state === 'CHANGES_REQUESTED' ? 'Requested changes to' : 'Reviewed'} pull request example/my-next-app#${op.number}`)
    }
    case 'prComment': {
      const p = find(op.number)
      if (!p) return nope('gh pr comment', 'not found')
      p.comments = [...(p.comments ?? []), { author: user(ME), body: op.body, createdAt: iso(0) }]
      return done(`gh pr comment ${op.number} --body "…"`, `${p.url}#issuecomment-${Math.floor(rand() * 1e9)}`)
    }
    case 'prClose':
    case 'prReopen': {
      const p = find(op.number)
      if (!p) return nope('gh pr', 'not found')
      p.state = op.type === 'prClose' ? 'CLOSED' : 'OPEN'
      p.closedAt = op.type === 'prClose' ? iso(0) : null
      return done(`gh pr ${op.type === 'prClose' ? 'close' : 'reopen'} ${op.number}`, `✓ ${op.type === 'prClose' ? 'Closed' : 'Reopened'} pull request example/my-next-app#${op.number}`)
    }
    case 'prReady': {
      const p = find(op.number)
      if (!p) return nope('gh pr ready', 'not found')
      p.isDraft = !!op.undo
      return done(`gh pr ready ${op.number}${op.undo ? ' --undo' : ''}`, op.undo ? `✓ Pull request #${op.number} is converted to "draft"` : `✓ Pull request #${op.number} is marked as "ready for review"`)
    }
    case 'prEdit': {
      const p = find(op.number)
      if (!p) return nope('gh pr edit', 'not found')
      if (op.title) p.title = op.title
      if (op.body !== undefined) p.body = op.body
      if (op.base) p.baseRefName = op.base
      p.labels = [...p.labels.filter((l) => !op.removeLabels?.includes(l.name)), ...(op.addLabels ?? []).map((name) => ({ name, color: 'a2eeef' }))]
      p.reviewRequests = [...(p.reviewRequests ?? []).filter((r) => !op.removeReviewers?.includes(r.login ?? '')), ...(op.addReviewers ?? []).map((login) => ({ login }))]
      return done(`gh pr edit ${op.number}`, p.url)
    }
    case 'runRerun': {
      const r = st.runs.find((x) => x.databaseId === op.id)
      if (r) {
        r.status = 'queued'
        r.conclusion = ''
        r.attempt = (r.attempt ?? 1) + 1
      }
      return done(`gh run rerun ${op.id}${op.failedOnly ? ' --failed' : ''}`, `✓ Requested rerun of run ${op.id}`)
    }
    case 'runCancel': {
      const r = st.runs.find((x) => x.databaseId === op.id)
      if (r) {
        r.status = 'completed'
        r.conclusion = 'cancelled'
      }
      return done(`gh run cancel ${op.id}`, `✓ Request to cancel workflow ${op.id} submitted.`)
    }
  }
}
