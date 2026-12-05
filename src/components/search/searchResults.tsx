import { useMemo, type ReactNode } from 'react'
import { useLocation, useNavigate } from 'react-router-dom'
import { CornerDownLeft } from 'lucide-react'
import { FrameworkIcon } from '../FrameworkIcon'
import { useGuestLock } from '../../lib/guest'
import { GROUP_OF, parseQuery, rankAll, type ParsedQuery, type RankedItem } from '../../lib/search/match'
import type { BadgeTone, SearchGroup, SearchItem, SearchKind } from '../../lib/search/types'
import { useSearchRecent } from '../../lib/search/recent'

export const GROUP_ORDER: SearchGroup[] = ['projects', 'pages', 'settings', 'actions', 'docker', 'servers', 'data', 'scripts', 'env', 'tools']

export const GROUP_LABEL: Record<SearchGroup, string> = {
  projects: 'Projects',
  pages: 'Pages & sections',
  settings: 'Settings',
  actions: 'Actions',
  docker: 'Docker',
  servers: 'Servers',
  data: 'Databases',
  scripts: 'Scripts',
  env: '.env',
  tools: 'Tools',
}

export const GROUP_CHIP: Record<SearchGroup, string> = { ...GROUP_LABEL, pages: 'Pages', data: 'Data' }

export const KIND_LABEL: Record<SearchKind, string> = {
  project: 'Project',
  page: 'Page',
  section: 'Section',
  setting: 'Setting',
  action: 'Action',
  container: 'Container',
  image: 'Image',
  volume: 'Volume',
  network: 'Network',
  compose: 'Compose',
  server: 'Server',
  connection: 'Connection',
  datasource: 'Database',
  script: 'Script',
  envfile: 'Env file',
  envkey: 'Env var',
  tool: 'Tool',
  theme: 'Appearance',
}

export interface ResultSection {
  key: string
  label: string
  group?: SearchGroup
  total: number
  rows: RankedItem[]
}

export interface SearchResults {
  parsed: ParsedQuery
  counts: Record<SearchGroup, number>
  total: number
  sections: ResultSection[]
  flat: RankedItem[]
}

/**
 * Rank the index for a query and shape it for display: a "top hit", then each
 * group (best group first) capped to a few rows — or, with a group picked,
 * that group's full list.
 */
export function useSearchResults(
  items: SearchItem[],
  query: string,
  group: SearchGroup | 'all',
  opts: { perGroup?: number; limit?: number; currentProjectId?: string | null; preferActions?: boolean } = {},
): SearchResults {
  const recent = useSearchRecent((s) => s.items)
  const { perGroup = 5, limit = 80, currentProjectId, preferActions } = opts
  return useMemo(() => {
    const parsed = parseQuery(query)
    const counts = Object.fromEntries(GROUP_ORDER.map((g) => [g, 0])) as Record<SearchGroup, number>
    if (parsed.empty) return { parsed, counts, total: 0, sections: [], flat: [] }
    const ranked = rankAll(items, parsed, { currentProjectId, recent })
    if (preferActions) for (const r of ranked) if (r.item.kind === 'action') r.score += 10
    if (preferActions) ranked.sort((a, b) => b.score - a.score)
    for (const r of ranked) counts[GROUP_OF[r.item.kind]]++
    const sections: ResultSection[] = []
    if (group !== 'all') {
      const rows = ranked.filter((r) => GROUP_OF[r.item.kind] === group).slice(0, limit)
      if (rows.length) sections.push({ key: group, label: GROUP_LABEL[group], group, total: counts[group], rows })
    } else if (ranked.length) {
      const top = ranked[0]
      sections.push({ key: 'top', label: 'Top hit', total: 1, rows: [top] })
      const byGroup = new Map<SearchGroup, RankedItem[]>()
      for (const r of ranked.slice(1)) {
        const g = GROUP_OF[r.item.kind]
        const list = byGroup.get(g) ?? []
        list.push(r)
        byGroup.set(g, list)
      }
      // groups in order of their best result
      const order = [...byGroup.entries()].sort((a, b) => b[1][0].score - a[1][0].score)
      for (const [g, list] of order) {
        const total = counts[g] - (GROUP_OF[top.item.kind] === g ? 1 : 0)
        sections.push({ key: g, label: GROUP_LABEL[g], group: g, total, rows: list.slice(0, perGroup) })
      }
    }
    return { parsed, counts, total: ranked.length, sections, flat: sections.flatMap((s) => s.rows) }
  }, [items, query, group, perGroup, limit, currentProjectId, preferActions, recent])
}

/** The project id in the current route, so its results rank first. */
export function useCurrentProjectId(): string | null {
  const { pathname } = useLocation()
  const m = /^\/projects\/([^/]+)/.exec(pathname)
  return m ? decodeURIComponent(m[1]) : null
}

/** Open a result: run its action or go to its page, remembering it as recent. */
export function useOpenResult() {
  const navigate = useNavigate()
  const { guardGuest } = useGuestLock()
  const pushItem = useSearchRecent((s) => s.pushItem)
  return (item: SearchItem) => {
    if (guardGuest()) return
    pushItem(item.id)
    if (item.run) void Promise.resolve(item.run()).catch(() => {})
    if (item.to) navigate(item.to)
  }
}

export function Highlight({ text, ranges }: { text: string; ranges: [number, number][] }) {
  if (!ranges.length) return <>{text}</>
  const parts: ReactNode[] = []
  let at = 0
  ranges.forEach(([s, e], i) => {
    if (s > at) parts.push(text.slice(at, s))
    parts.push(
      <mark key={i} className="rounded-[3px] bg-accent/20 px-[1px] text-accent">
        {text.slice(s, e)}
      </mark>,
    )
    at = e
  })
  if (at < text.length) parts.push(text.slice(at))
  return <>{parts}</>
}

const BADGE: Record<BadgeTone, string> = {
  neutral: 'border-edge bg-panel2 text-slate-400',
  accent: 'border-accent/30 bg-accent/10 text-accent',
  emerald: 'border-emerald-500/30 bg-emerald-500/10 text-emerald-400',
  amber: 'border-amber-500/30 bg-amber-500/10 text-amber-400',
  rose: 'border-rose-500/30 bg-rose-500/10 text-rose-400',
  sky: 'border-sky-500/30 bg-sky-500/10 text-sky-400',
  violet: 'border-violet-500/30 bg-violet-500/10 text-violet-300',
}

export function ResultRow({
  r,
  active,
  onPick,
  onHover,
  dense,
}: {
  r: RankedItem
  active: boolean
  onPick: () => void
  onHover: () => void
  dense?: boolean
}) {
  const { item } = r
  const Icon = item.icon
  return (
    <button
      type="button"
      data-active={active || undefined}
      onMouseDown={(e) => e.preventDefault()}
      onClick={onPick}
      onMouseMove={onHover}
      className={`group flex w-full items-center gap-3 rounded-lg px-2.5 text-left transition-colors ${dense ? 'py-1.5' : 'py-2'} ${
        active ? 'bg-accent/10' : 'hover:bg-slate-800/40'
      }`}
    >
      <span
        className={`flex h-7 w-7 shrink-0 items-center justify-center rounded-md border ${
          active ? 'border-accent/40 bg-accent/10 text-accent' : 'border-edge bg-panel2/60 text-slate-400'
        }`}
      >
        {item.framework ? <FrameworkIcon framework={item.framework} size={4} /> : <Icon size={14} />}
      </span>
      <span className="min-w-0 flex-1">
        <span className="flex min-w-0 items-baseline gap-2">
          <span className={`truncate text-sm ${active ? 'text-white' : 'text-slate-200'}`}>
            <Highlight text={item.title} ranges={r.titleRanges} />
          </span>
          {item.subtitle && (
            <span className="min-w-0 truncate font-mono text-[11px] text-slate-500">
              <Highlight text={item.subtitle} ranges={r.subtitleRanges} />
              {dense && item.crumbs && item.crumbs.length > 1 && (
            <span className="ml-auto shrink-0 truncate pl-2 text-[11px] text-slate-500">{item.crumbs.slice(1).join(' › ')}</span>
          )}
        </span>
          )}
        </span>
        {item.crumbs && item.crumbs.length > 0 && !dense && (
          <span className="mt-0.5 block truncate text-[11px] text-slate-500">{item.crumbs.join(' › ')}</span>
        )}
      </span>
      {item.badges?.slice(0, 2).map((b) => (
        <span key={b.text} className={`hidden shrink-0 rounded-full border px-1.5 py-[1px] text-[10px] sm:inline ${BADGE[b.tone]}`}>
          {b.text}
        </span>
      ))}
      <span className="w-16 shrink-0 text-right text-[10px] tracking-wide text-slate-600 uppercase">{KIND_LABEL[item.kind]}</span>
      <CornerDownLeft size={13} className={`shrink-0 ${active ? 'text-slate-400' : 'text-transparent'}`} />
    </button>
  )
}
