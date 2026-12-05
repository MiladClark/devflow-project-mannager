/**
 * Query parsing and ranking for the app-wide search.
 *
 * Syntax (all optional, freely combined):
 *   word word        every word must match (title, path, keywords, breadcrumb…)
 *   "two words"      an exact phrase
 *   -word            leave out results that mention it
 *   >                start with > to search actions only (start, stop, open…)
 *   @                start with @ to search projects only
 *   type:docker      a kind of result (project, page, setting, action, container, image,
 *                    volume, network, compose, server, connection, data, script, env, tool, theme)
 *   is:running       a state (running, stopped, error, dirty, clean, exited, paused,
 *                    healthy, unhealthy, dangling, pinned)
 *   port:3000        anything bound to / configured for a port
 *   fw:next          a framework     pm:pnpm   a package manager
 *   project:shop     results inside a project (also p:shop)
 *   branch:main      projects on a git branch    engine:postgres   a database engine
 * A filter can be negated: -is:running, -type:page.
 */
import type { SearchGroup, SearchItem, SearchKind } from './types'

export interface QueryFilter {
  key: string
  value: string
  negate: boolean
}

export interface ParsedQuery {
  raw: string
  /** lowercased words / phrases that must all match */
  terms: string[]
  /** lowercased words / phrases that must not appear */
  exclude: string[]
  /** kinds asked for with type:/in: (null = any) */
  kinds: Set<SearchKind> | null
  excludeKinds: Set<SearchKind>
  filters: QueryFilter[]
  /** "> …" = actions, "@ …" = projects */
  scope: 'all' | 'actions' | 'projects'
  /** the query has anything to search for */
  empty: boolean
}

const KIND_ALIASES: Record<string, SearchKind[]> = {
  project: ['project'],
  projects: ['project'],
  p: ['project'],
  page: ['page', 'section'],
  pages: ['page', 'section'],
  section: ['section', 'page'],
  tab: ['section'],
  setting: ['setting'],
  settings: ['setting'],
  set: ['setting'],
  option: ['setting'],
  action: ['action'],
  actions: ['action'],
  cmd: ['action'],
  command: ['action'],
  commands: ['action'],
  docker: ['container', 'image', 'volume', 'network', 'compose'],
  container: ['container'],
  containers: ['container'],
  image: ['image'],
  images: ['image'],
  volume: ['volume'],
  volumes: ['volume'],
  network: ['network'],
  networks: ['network'],
  net: ['network'],
  compose: ['compose'],
  stack: ['compose'],
  server: ['server'],
  servers: ['server'],
  ssh: ['server'],
  host: ['server'],
  remote: ['server'],
  connection: ['connection'],
  connections: ['connection'],
  conn: ['connection'],
  db: ['connection', 'datasource'],
  database: ['connection', 'datasource'],
  data: ['connection', 'datasource'],
  source: ['datasource'],
  sources: ['datasource'],
  script: ['script'],
  scripts: ['script'],
  npm: ['script'],
  env: ['envfile', 'envkey'],
  '.env': ['envfile', 'envkey'],
  envfile: ['envfile'],
  var: ['envkey'],
  variable: ['envkey'],
  key: ['envkey'],
  tool: ['tool'],
  tools: ['tool'],
  app: ['tool'],
  theme: ['theme'],
  appearance: ['theme'],
}

/** filter key → facet name on SearchItem.facets */
const FACET_ALIASES: Record<string, string> = {
  port: 'port',
  fw: 'framework',
  framework: 'framework',
  pm: 'pm',
  project: 'project',
  p: 'project',
  in: 'project',
  branch: 'branch',
  engine: 'engine',
  image: 'image',
}

export const GROUP_OF: Record<SearchKind, SearchGroup> = {
  project: 'projects',
  page: 'pages',
  section: 'pages',
  setting: 'settings',
  action: 'actions',
  container: 'docker',
  image: 'docker',
  volume: 'docker',
  network: 'docker',
  compose: 'docker',
  server: 'servers',
  connection: 'data',
  datasource: 'data',
  script: 'scripts',
  envfile: 'env',
  envkey: 'env',
  tool: 'tools',
  theme: 'settings',
}

/** Split a query into words, keeping "quoted phrases" (and -"quoted phrases") together. */
function tokenize(q: string): string[] {
  const out: string[] = []
  const re = /(-?)"([^"]*)"?|(\S+)/g
  let m: RegExpExecArray | null
  while ((m = re.exec(q))) {
    if (m[3] !== undefined) out.push(m[3])
    else if (m[2].trim()) out.push(`${m[1]}"${m[2].trim()}`)
  }
  return out
}

export function parseQuery(raw: string): ParsedQuery {
  let q = raw.trim()
  let scope: ParsedQuery['scope'] = 'all'
  if (q.startsWith('>')) {
    scope = 'actions'
    q = q.slice(1)
  } else if (q.startsWith('@')) {
    scope = 'projects'
    q = q.slice(1)
  }
  const terms: string[] = []
  const exclude: string[] = []
  const filters: QueryFilter[] = []
  let kinds: Set<SearchKind> | null = null
  const excludeKinds = new Set<SearchKind>()

  for (const tok of tokenize(q)) {
    const negate = tok.startsWith('-') && tok.length > 1
    const body = negate ? tok.slice(1) : tok
    if (body.startsWith('"')) {
      const phrase = body.slice(1).toLowerCase()
      ;(negate ? exclude : terms).push(phrase)
      continue
    }
    const colon = body.indexOf(':')
    if (colon > 0 && colon < body.length - 1) {
      const key = body.slice(0, colon).toLowerCase()
      const value = body.slice(colon + 1).toLowerCase()
      if (key === 'type' || key === 'kind' || (key === 'in' && KIND_ALIASES[value])) {
        const ks = KIND_ALIASES[value]
        if (ks) {
          if (negate) ks.forEach((k) => excludeKinds.add(k))
          else {
            kinds ??= new Set()
            ks.forEach((k) => kinds!.add(k))
          }
          continue
        }
      }
      if (key === 'is' || key === 'has' || FACET_ALIASES[key]) {
        filters.push({ key: key === 'is' || key === 'has' ? 'is' : FACET_ALIASES[key], value, negate })
        continue
      }
    }
    // a bare "-" or an unknown key:value is searched as plain text
    const word = body.toLowerCase()
    if (word) (negate ? exclude : terms).push(word)
  }
  if (scope === 'actions') kinds = new Set(['action'])
  if (scope === 'projects') kinds = new Set(['project'])
  return {
    raw,
    terms,
    exclude,
    kinds,
    excludeKinds,
    filters,
    scope,
    empty: terms.length === 0 && filters.length === 0 && !kinds && excludeKinds.size === 0 && exclude.length === 0,
  }
}

// ---------------------------------------------------------------- scoring

/** Damerau–Levenshtein distance, capped (returns cap+1 when over). */
function editDistance(a: string, b: string, cap: number): number {
  if (Math.abs(a.length - b.length) > cap) return cap + 1
  const d: number[][] = Array.from({ length: a.length + 1 }, (_, i) => [i, ...Array(b.length).fill(0)])
  for (let j = 1; j <= b.length; j++) d[0][j] = j
  for (let i = 1; i <= a.length; i++) {
    let rowMin = Infinity
    for (let j = 1; j <= b.length; j++) {
      const cost = a[i - 1] === b[j - 1] ? 0 : 1
      d[i][j] = Math.min(d[i - 1][j] + 1, d[i][j - 1] + 1, d[i - 1][j - 1] + cost)
      if (i > 1 && j > 1 && a[i - 1] === b[j - 2] && a[i - 2] === b[j - 1]) d[i][j] = Math.min(d[i][j], d[i - 2][j - 2] + 1)
      rowMin = Math.min(rowMin, d[i][j])
    }
    if (rowMin > cap) return cap + 1
  }
  return d[a.length][b.length]
}

/** Start offsets of the words in a (lowercased) text: after a separator or a camelCase hump. */
function wordStarts(original: string): number[] {
  const starts: number[] = []
  for (let i = 0; i < original.length; i++) {
    const c = original[i]
    const prev = original[i - 1]
    if (!/[\p{L}\p{N}]/u.test(c)) continue
    if (i === 0 || !/[\p{L}\p{N}]/u.test(prev) || (/\p{Lu}/u.test(c) && /\p{Ll}/u.test(prev)) || (/\p{N}/u.test(c) && !/\p{N}/u.test(prev))) {
      starts.push(i)
    }
  }
  return starts
}

export interface FieldMatch {
  score: number
  /** [start, end) character ranges in the field */
  ranges: [number, number][]
}

const NO_MATCH: FieldMatch = { score: 0, ranges: [] }

/** How hard to try on a field: titles get acronyms, typos and fuzzy matching; long text only substrings. */
export type MatchMode = 'full' | 'typo' | 'plain'

const isWordChar = (c: string | undefined) => !!c && /[\p{L}\p{N}]/u.test(c)

/** How well one term matches one text field (0 = not at all, 100 = exactly). */
export function matchField(term: string, original: string, mode: MatchMode = 'full'): FieldMatch {
  if (!term || !original) return NO_MATCH
  const text = original.toLowerCase()
  if (text === term) return { score: 100, ranges: [[0, text.length]] }
  if (text.startsWith(term)) return { score: 90, ranges: [[0, term.length]] }
  // substring: a hit at a word start (after a separator or a camelCase hump) beats one mid-word
  let idx = text.indexOf(term)
  let first = -1
  while (idx >= 0) {
    const prev = original[idx - 1]
    const atWord = !isWordChar(prev) || (/\p{Lu}/u.test(original[idx]) && /\p{Ll}/u.test(prev))
    if (atWord) return { score: 80, ranges: [[idx, idx + term.length]] }
    if (first < 0) first = idx
    idx = text.indexOf(term, idx + 1)
  }
  if (first >= 0) return { score: Math.max(50, 65 - first), ranges: [[first, first + term.length]] }
  if (mode === 'plain' || term.includes(' ')) return NO_MATCH // a phrase only matches as a whole
  const starts = wordStarts(original)

  // acronym: "dc" → Docker Compose, "pp" → Preferred port
  if (mode === 'full' && term.length >= 2 && starts.length >= term.length) {
    const initials = starts.map((s) => text[s]).join('')
    const ai = initials.indexOf(term)
    if (ai >= 0) {
      return { score: 58, ranges: starts.slice(ai, ai + term.length).map((s) => [s, s + 1] as [number, number]) }
    }
  }

  // typo tolerance against words (or their start): "contaner" → container, "prefered" → preferred
  if (term.length >= 4) {
    const cap = term.length >= 8 ? 2 : 1
    for (const s of starts) {
      let e = s
      while (e < text.length && isWordChar(text[e])) e++
      const word = text.slice(s, e)
      if (word.length < term.length - cap) continue
      // compare with the word's prefixes around the term's length (a typo can add or drop letters)
      for (let len = Math.max(1, term.length - cap); len <= Math.min(word.length, term.length + cap); len++) {
        if (editDistance(term, word.slice(0, len), cap) <= cap) return { score: 42, ranges: [[s, s + len]] }
      }
    }
  }

  // fuzzy subsequence, preferring word starts and runs: "gtbr" → Git branches
  if (mode === 'full' && term.length >= 2) {
    const ranges: [number, number][] = []
    let ti = 0
    let score = 0
    let lastHit = -2
    const startSet = new Set(starts)
    for (let i = 0; i < text.length && ti < term.length; i++) {
      if (text[i] !== term[ti]) continue
      if (i === lastHit + 1 && ranges.length) ranges[ranges.length - 1][1] = i + 1
      else ranges.push([i, i + 1])
      score += startSet.has(i) ? 3 : i === lastHit + 1 ? 2 : 0.5
      lastHit = i
      ti++
    }
    if (ti === term.length) {
      const span = ranges[ranges.length - 1][1] - ranges[0][0]
      if (span <= term.length * 4) {
        const quality = score / (term.length * 3) // 0..1
        const fuzzy = Math.round(18 + quality * 22)
        if (fuzzy >= 24) return { score: fuzzy, ranges }
      }
    }
  }
  return NO_MATCH
}

const FIELD_WEIGHTS = { title: 1, keywords: 0.55, subtitle: 0.5, crumbs: 0.62 } as const
const FIELD_MODES: Record<keyof typeof FIELD_WEIGHTS, MatchMode> = { title: 'full', crumbs: 'typo', keywords: 'typo', subtitle: 'plain' }

export interface RankedItem {
  item: SearchItem
  score: number
  /** highlight ranges in the title */
  titleRanges: [number, number][]
  subtitleRanges: [number, number][]
}

function facetValues(item: SearchItem, key: string): string[] {
  const v = item.facets?.[key]
  if (v === undefined || v === null) return []
  return (Array.isArray(v) ? v : [v]).map((x) => String(x).toLowerCase())
}

function passesFilter(item: SearchItem, f: QueryFilter): boolean {
  let ok: boolean
  if (f.key === 'is') {
    ok = (item.flags ?? []).some((x) => x === f.value || x.startsWith(f.value))
  } else if (f.key === 'port') {
    ok = facetValues(item, 'port').includes(f.value)
  } else {
    ok = facetValues(item, f.key).some((x) => x.includes(f.value))
  }
  return f.negate ? !ok : ok
}

function mergeRanges(rs: [number, number][]): [number, number][] {
  if (rs.length < 2) return rs
  const sorted = [...rs].sort((a, b) => a[0] - b[0])
  const out: [number, number][] = [sorted[0]]
  for (const r of sorted.slice(1)) {
    const last = out[out.length - 1]
    if (r[0] <= last[1]) last[1] = Math.max(last[1], r[1])
    else out.push([...r])
  }
  return out
}

export interface RankContext {
  /** project the user is looking at: its sections and actions come first */
  currentProjectId?: string | null
  /** recently opened item ids, most recent first */
  recent?: string[]
}

/** Score one item against a parsed query; null when it doesn't match. */
export function rankItem(item: SearchItem, q: ParsedQuery, ctx: RankContext = {}): RankedItem | null {
  if (q.kinds && !q.kinds.has(item.kind)) return null
  if (q.excludeKinds.has(item.kind)) return null
  for (const f of q.filters) if (!passesFilter(item, f)) return null

  const crumbs = item.crumbs?.join(' › ') ?? ''
  // the kind is searchable too ("container", "setting", "script")
  const fields = { title: item.title, keywords: `${item.keywords ?? ''} ${item.kind}`, subtitle: item.subtitle ?? '', crumbs }

  for (const ex of q.exclude) {
    const all = `${fields.title} ${fields.keywords} ${fields.subtitle} ${fields.crumbs}`.toLowerCase()
    if (all.includes(ex)) return null
  }

  let score = 0
  const titleRanges: [number, number][] = []
  const subtitleRanges: [number, number][] = []
  let titleHits = 0
  for (const term of q.terms) {
    let best = 0
    let bestField: keyof typeof fields | null = null
    let bestRanges: [number, number][] = []
    for (const key of Object.keys(fields) as (keyof typeof fields)[]) {
      const m = matchField(term, fields[key], FIELD_MODES[key])
      const s = m.score * FIELD_WEIGHTS[key]
      if (s > best) {
        best = s
        bestField = key
        bestRanges = m.ranges
      }
    }
    if (best === 0) return null
    if (bestField === 'title') {
      titleRanges.push(...bestRanges)
      titleHits++
    } else if (bestField === 'subtitle') subtitleRanges.push(...bestRanges)
    score += best
  }

  if (q.terms.length) {
    score /= q.terms.length
    // the whole query reads in the title ("git branches" in "Git branches")
    const phrase = q.terms.join(' ')
    if (q.terms.length > 1 && item.title.toLowerCase().includes(phrase)) score += 25
    else if (titleHits === q.terms.length) score += 8
  } else {
    score = 30 // filters only: keep the natural order
  }

  score += item.boost ?? 0
  if (ctx.currentProjectId && item.projectId === ctx.currentProjectId) score += 18
  const r = ctx.recent?.indexOf(item.id) ?? -1
  if (r >= 0) score += Math.max(4, 16 - r)

  return { item, score, titleRanges: mergeRanges(titleRanges), subtitleRanges: mergeRanges(subtitleRanges) }
}

export function rankAll(items: SearchItem[], q: ParsedQuery, ctx: RankContext = {}): RankedItem[] {
  const out: RankedItem[] = []
  for (const it of items) {
    const r = rankItem(it, q, ctx)
    if (r) out.push(r)
  }
  out.sort((a, b) => b.score - a.score || a.item.title.localeCompare(b.item.title))
  return out
}
