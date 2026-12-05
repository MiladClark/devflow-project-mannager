import { useDeferredValue, useEffect, useMemo, useRef, useState } from 'react'
import { Clock, HelpCircle, Loader2, Search, Sparkles, X } from 'lucide-react'
import { useApp } from '../state/store'
import { useGuestLock } from '../lib/guest'
import { FloatingPortal, useAnchoredStyle } from './Floating'
import { useSearchIndex } from '../lib/search/useSearchIndex'
import { useSearchRecent } from '../lib/search/recent'
import { parseQuery, type RankedItem } from '../lib/search/match'
import type { SearchGroup } from '../lib/search/types'
import {
  GROUP_CHIP,
  GROUP_ORDER,
  ResultRow,
  useCurrentProjectId,
  useOpenResult,
  useSearchResults,
} from './search/searchResults'

/** Starter filters offered on an empty query — each inserts its token. */
const QUICK_FILTERS: { token: string; label: string }[] = [
  { token: 'is:running ', label: 'Running' },
  { token: '> ', label: 'Actions' },
  { token: 'type:setting ', label: 'Settings' },
  { token: 'type:docker ', label: 'Docker' },
  { token: 'type:env ', label: 'Env vars' },
  { token: 'type:script ', label: 'Scripts' },
  { token: 'is:dirty ', label: 'Uncommitted changes' },
  { token: 'port:', label: 'By port' },
]

/** [example, meaning, token inserted when clicked] */
const SYNTAX: [string, string, string?][] = [
  ['word word', 'every word must match — name, path, command, keywords'],
  ['"exact phrase"', 'match the words together', '"'],
  ['-word', 'leave out results that mention it', '-'],
  ['> start', 'actions only (start, stop, open, build…)', '> '],
  ['@shop', 'projects only', '@'],
  ['type:docker', 'project · page · setting · action · container · image · volume · network · compose · server · db · script · env · tool · theme', 'type:'],
  ['is:running', 'running · stopped · error · dirty · clean · ahead · behind · exited · healthy · dangling · pinned · autostart', 'is:'],
  ['port:3000', 'projects, containers, servers and databases on a port', 'port:'],
  ['fw:next  pm:pnpm', 'framework / package manager', 'fw:'],
  ['project:shop', 'everything inside a project (also p:)', 'project:'],
  ['branch:main  engine:postgres', 'git branch / database engine', 'branch:'],
]

/** Filter tokens the parser understood, so they can be shown (and removed) as chips. */
function filterTokens(q: string): string[] {
  return (q.match(/(^|\s)-?(type|kind|is|has|port|fw|framework|pm|project|p|branch|engine|image|in):\S+/gi) ?? []).map((t) => t.trim())
}

export function SearchBox({ className }: { className?: string }) {
  const { guardGuest } = useGuestLock()
  const setStoreSearch = useApp((s) => s.setSearch)
  const [query, setQuery] = useState('')
  const [open, setOpen] = useState(false)
  const [focused, setFocused] = useState(false)
  const [group, setGroup] = useState<SearchGroup | 'all'>('all')
  const [active, setActive] = useState(0)
  const [help, setHelp] = useState(false)
  const ref = useRef<HTMLDivElement>(null)
  const inputRef = useRef<HTMLInputElement>(null)
  const panelRef = useRef<HTMLDivElement>(null)
  const listRef = useRef<HTMLDivElement>(null)

  const showPanel = open && (focused || query.length > 0)
  const { items, loading } = useSearchIndex(showPanel)
  const currentProjectId = useCurrentProjectId()
  const deferred = useDeferredValue(query)
  const res = useSearchResults(items, deferred, group, { currentProjectId })
  const openResult = useOpenResult()
  const recentIds = useSearchRecent((s) => s.items)
  const recentQueries = useSearchRecent((s) => s.queries)
  const pushQuery = useSearchRecent((s) => s.pushQuery)
  const removeQuery = useSearchRecent((s) => s.removeQuery)
  const clearRecent = useSearchRecent((s) => s.clear)

  const empty = res.parsed.empty
  // recents on an empty query, resolved against the live index (gone items drop out)
  const recentRows = useMemo<RankedItem[]>(() => {
    if (!empty) return []
    const byId = new Map(items.map((i) => [i.id, i]))
    return recentIds.flatMap((id) => {
      const item = byId.get(id)
      return item ? [{ item, score: 0, titleRanges: [], subtitleRanges: [] }] : []
    })
  }, [empty, items, recentIds])
  const rows = empty ? recentRows : res.flat

  // the Dashboard / Projects lists filter by the plain words of the query
  useEffect(() => {
    const p = parseQuery(query)
    setStoreSearch(p.scope === 'all' && !p.kinds && p.filters.length === 0 ? p.terms.join(' ') : '')
  }, [query, setStoreSearch])

  useEffect(() => setActive(0), [deferred, group])

  // keep the active row in view while arrowing through a long list
  useEffect(() => {
    listRef.current?.querySelector('[data-active]')?.scrollIntoView({ block: 'nearest' })
  }, [active])

  useEffect(() => {
    function onClick(e: MouseEvent) {
      const t = e.target as Node
      if (ref.current?.contains(t) || panelRef.current?.contains(t)) return
      setOpen(false)
      setHelp(false)
    }
    window.addEventListener('mousedown', onClick)
    return () => window.removeEventListener('mousedown', onClick)
  }, [])

  useEffect(() => {
    function onKeyDown(e: KeyboardEvent) {
      if (e.key !== '/' || e.ctrlKey || e.metaKey || e.altKey) return
      const target = e.target as HTMLElement
      if (target.tagName === 'INPUT' || target.tagName === 'TEXTAREA' || target.isContentEditable || target.closest?.('.xterm')) return
      e.preventDefault()
      if (guardGuest()) return
      inputRef.current?.focus()
      setOpen(true)
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [guardGuest])

  function pick(r: RankedItem) {
    if (!empty) pushQuery(query)
    setOpen(false)
    setHelp(false)
    setQuery('')
    setGroup('all')
    inputRef.current?.blur()
    openResult(r.item)
  }

  function insert(token: string) {
    const next = token.startsWith('>') || token.startsWith('@') ? `${token}${query.replace(/^[>@]\s*/, '')}` : `${query.trim() ? `${query.trim()} ` : ''}${token}`
    setQuery(next)
    setOpen(true)
    requestAnimationFrame(() => {
      inputRef.current?.focus()
      inputRef.current?.setSelectionRange(next.length, next.length)
    })
  }

  function removeToken(tok: string) {
    setQuery((q) => q.replace(tok, '').replace(/\s{2,}/g, ' ').trimStart())
    inputRef.current?.focus()
  }

  const groupsWithHits = GROUP_ORDER.filter((g) => res.counts[g] > 0)
  const cycleGroup = (dir: 1 | -1) => {
    const list: (SearchGroup | 'all')[] = ['all', ...groupsWithHits]
    const i = Math.max(0, list.indexOf(group))
    setGroup(list[(i + dir + list.length) % list.length])
  }

  function onKeyDown(e: React.KeyboardEvent) {
    if (e.key === 'Escape') {
      e.preventDefault()
      if (help) setHelp(false)
      else if (query) {
        setQuery('')
        setGroup('all')
      } else {
        setOpen(false)
        inputRef.current?.blur()
      }
      return
    }
    if (e.key === 'Tab' && !empty && groupsWithHits.length) {
      e.preventDefault()
      cycleGroup(e.shiftKey ? -1 : 1)
      return
    }
    if (!rows.length) return
    if (e.key === 'ArrowDown') {
      e.preventDefault()
      setOpen(true)
      setActive((a) => (a + 1) % rows.length)
    } else if (e.key === 'ArrowUp') {
      e.preventDefault()
      setActive((a) => (a - 1 + rows.length) % rows.length)
    } else if (e.key === 'PageDown') {
      e.preventDefault()
      setActive((a) => Math.min(rows.length - 1, a + 8))
    } else if (e.key === 'PageUp') {
      e.preventDefault()
      setActive((a) => Math.max(0, a - 8))
    } else if (e.key === 'Enter') {
      e.preventDefault()
      const r = rows[active]
      if (r) pick(r)
    }
  }

  // a wide panel centred under the box (the box itself is narrow in the title bar)
  const anchor = useAnchoredStyle(ref, showPanel, { placement: 'bottom-stretch', offset: 8 })
  const vw = typeof document !== 'undefined' ? document.documentElement.clientWidth : 1200
  const width = Math.min(780, vw - 24)
  const centre = typeof anchor.left === 'number' && typeof anchor.width === 'number' ? anchor.left + anchor.width / 2 : vw / 2
  const panelStyle = { ...anchor, width, left: Math.max(12, Math.min(vw - width - 12, centre - width / 2)) }

  const tokens = filterTokens(query)
  const scope = res.parsed.scope
  let rowIndex = -1

  return (
    <div ref={ref} className={`relative mx-auto w-full max-w-md ${className ?? ''}`}>
      <div
        className={`app-frost-control group flex h-9 items-center gap-2 rounded-xl border px-2.5 transition-all ${
          focused ? 'border-accent/50 ring-2 ring-accent/15' : 'border-edge hover:border-accent/35'
        }`}
      >
        <Search size={15} strokeWidth={2} className={`shrink-0 transition-colors ${focused ? 'text-accent' : 'text-slate-500 group-hover:text-slate-400'}`} />
        <input
          ref={inputRef}
          value={query}
          onChange={(e) => {
            setQuery(e.target.value)
            setOpen(true)
          }}
          onFocus={() => {
            if (guardGuest()) return
            setFocused(true)
            setOpen(true)
          }}
          onBlur={() => setFocused(false)}
          onKeyDown={onKeyDown}
          placeholder="Search everything — projects, settings, containers, .env…"
          spellCheck={false}
          className="min-w-0 flex-1 bg-transparent text-sm text-slate-200 placeholder-slate-500 outline-none"
        />
        {loading && showPanel && <Loader2 size={13} className="shrink-0 animate-spin text-slate-500" />}
        {query ? (
          <button
            type="button"
            onMouseDown={(e) => e.preventDefault()}
            onClick={() => {
              setQuery('')
              setGroup('all')
              inputRef.current?.focus()
            }}
            title="Clear search"
            className="flex h-6 w-6 shrink-0 items-center justify-center rounded-md text-slate-500 transition-colors hover:bg-slate-800/60 hover:text-slate-200"
          >
            <X size={14} />
          </button>
        ) : (
          <kbd className="hidden shrink-0 rounded-md border border-edge bg-bg/80 px-1.5 py-0.5 font-mono text-[10px] text-slate-500 sm:inline">/</kbd>
        )}
      </div>

      {showPanel && (
        <FloatingPortal>
          <div
            ref={panelRef}
            style={panelStyle}
            className="app-frost-popover animate-pop-in flex max-h-[min(640px,75vh)] flex-col overflow-hidden rounded-2xl border border-edge shadow-2xl"
            role="listbox"
            aria-label="Search results"
          >
            {/* ---- filter chips ---- */}
            {!empty && (
              <div className="flex shrink-0 items-center gap-1 overflow-x-auto border-b border-edge px-2 py-1.5">
                {(['all', ...GROUP_ORDER] as const).map((g) => {
                  const n = g === 'all' ? res.total : res.counts[g]
                  if (g !== 'all' && n === 0) return null
                  return (
                    <button
                      key={g}
                      type="button"
                      onMouseDown={(e) => e.preventDefault()}
                      onClick={() => setGroup(g)}
                      className={`flex shrink-0 items-center gap-1.5 rounded-lg px-2.5 py-1 text-xs transition-colors ${
                        group === g ? 'bg-accent/15 text-accent' : 'text-slate-400 hover:bg-slate-800/50 hover:text-slate-200'
                      }`}
                    >
                      {g === 'all' ? 'All' : GROUP_CHIP[g]}
                      <span className={`rounded-full px-1.5 text-[10px] ${group === g ? 'bg-accent/20' : 'bg-panel2 text-slate-500'}`}>{n}</span>
                    </button>
                  )
                })}
              </div>
            )}
            {(tokens.length > 0 || scope !== 'all') && (
              <div className="flex shrink-0 flex-wrap items-center gap-1.5 border-b border-edge px-3 py-1.5 text-[11px] text-slate-500">
                <span>Filters:</span>
                {scope !== 'all' && (
                  <button
                    type="button"
                    onMouseDown={(e) => e.preventDefault()}
                    onClick={() => setQuery((q) => q.replace(/^\s*[>@]\s*/, ''))}
                    className="flex items-center gap-1 rounded-md border border-accent/30 bg-accent/10 px-1.5 py-0.5 font-mono text-accent"
                  >
                    {scope === 'actions' ? '> actions only' : '@ projects only'} <X size={10} />
                  </button>
                )}
                {tokens.map((t) => (
                  <button
                    key={t}
                    type="button"
                    onMouseDown={(e) => e.preventDefault()}
                    onClick={() => removeToken(t)}
                    className={`flex items-center gap-1 rounded-md border px-1.5 py-0.5 font-mono ${
                      t.startsWith('-') ? 'border-rose-500/30 bg-rose-500/10 text-rose-300' : 'border-accent/30 bg-accent/10 text-accent'
                    }`}
                  >
                    {t} <X size={10} />
                  </button>
                ))}
              </div>
            )}

            {/* ---- results ---- */}
            <div ref={listRef} className="min-h-0 flex-1 overflow-y-auto p-1.5">
              {help ? (
                <div className="p-2">
                  <p className="mb-2 flex items-center gap-1.5 text-xs font-semibold text-slate-300">
                    <Sparkles size={13} className="text-accent" /> Search syntax
                  </p>
                  <table className="w-full text-xs">
                    <tbody>
                      {SYNTAX.map(([ex, what, token]) => (
                        <tr key={ex} className="border-t border-edge/60 align-top">
                          <td className="py-1.5 pr-3 whitespace-nowrap">
                            {token ? (
                              <button
                                type="button"
                                onMouseDown={(e) => e.preventDefault()}
                                onClick={() => {
                                  setHelp(false)
                                  insert(token)
                                }}
                                className="font-mono text-accent hover:underline"
                              >
                                {ex}
                              </button>
                            ) : (
                              <span className="font-mono text-slate-300">{ex}</span>
                            )}
                          </td>
                          <td className="py-1.5 text-slate-400">{what}</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                  <p className="mt-3 text-[11px] text-slate-500">
                    Typos are forgiven (<span className="font-mono">contaner</span>), initials work (<span className="font-mono">dc</span> → Docker Compose), and
                    results in the project you're viewing come first. Environment variables are indexed by name only — values never leave the file.
                  </p>
                </div>
              ) : empty ? (
                <div className="flex flex-col gap-3 p-1.5">
                  <div>
                    <p className="px-1.5 pb-1.5 text-[10px] font-semibold tracking-wider text-slate-500 uppercase">Filter by</p>
                    <div className="flex flex-wrap gap-1.5 px-1">
                      {QUICK_FILTERS.map((f) => (
                        <button
                          key={f.token}
                          type="button"
                          onMouseDown={(e) => e.preventDefault()}
                          onClick={() => insert(f.token)}
                          className="flex items-center gap-1.5 rounded-lg border border-edge px-2 py-1 text-xs text-slate-300 hover:border-accent/40 hover:text-white"
                        >
                          <span className="font-mono text-[10px] text-accent">{f.token.trim()}</span> {f.label}
                        </button>
                      ))}
                    </div>
                  </div>
                  {recentQueries.length > 0 && (
                    <div>
                      <p className="px-1.5 pb-1 text-[10px] font-semibold tracking-wider text-slate-500 uppercase">Recent searches</p>
                      <div className="flex flex-wrap gap-1.5 px-1">
                        {recentQueries.map((q) => (
                          <span key={q} className="group/q flex items-center rounded-lg border border-edge text-xs text-slate-300">
                            <button type="button" onMouseDown={(e) => e.preventDefault()} onClick={() => setQuery(q)} className="flex items-center gap-1.5 py-1 pl-2 hover:text-white">
                              <Clock size={11} className="text-slate-500" /> {q}
                            </button>
                            <button type="button" onMouseDown={(e) => e.preventDefault()} onClick={() => removeQuery(q)} title="Forget" className="px-1.5 py-1 text-slate-600 hover:text-rose-400">
                              <X size={10} />
                            </button>
                          </span>
                        ))}
                      </div>
                    </div>
                  )}
                  <div>
                    <div className="flex items-center justify-between px-1.5 pb-1">
                      <p className="text-[10px] font-semibold tracking-wider text-slate-500 uppercase">{recentRows.length ? 'Recently opened' : 'Type to search everything in DevFlow'}</p>
                      {(recentRows.length > 0 || recentQueries.length > 0) && (
                        <button type="button" onMouseDown={(e) => e.preventDefault()} onClick={clearRecent} className="text-[10px] text-slate-500 hover:text-slate-300">
                          Clear history
                        </button>
                      )}
                    </div>
                    {recentRows.map((r) => {
                      rowIndex++
                      const i = rowIndex
                      return <ResultRow key={r.item.id} r={r} active={i === active} onPick={() => pick(r)} onHover={() => setActive(i)} />
                    })}
                    {!recentRows.length && (
                      <p className="px-1.5 text-xs text-slate-500">
                        Projects and their tabs, every setting, actions, Docker containers / images / volumes, SSH servers, databases, npm scripts and .env variable names.
                      </p>
                    )}
                  </div>
                </div>
              ) : res.sections.length === 0 ? (
                <div className="px-3 py-6 text-center">
                  <p className="text-sm text-slate-400">No results for “{query.trim()}”</p>
                  <p className="mt-1 text-xs text-slate-500">
                    {loading ? 'Still indexing scripts and .env files…' : 'Try fewer words, remove a filter, or press ? for the syntax.'}
                  </p>
                </div>
              ) : (
                res.sections.map((sec) => (
                  <div key={sec.key} className="mb-1">
                    <div className="flex items-center justify-between px-2.5 pt-2 pb-1">
                      <p className="text-[10px] font-semibold tracking-wider text-slate-500 uppercase">
                        {sec.label}
                        {sec.key !== 'top' && <span className="ml-1.5 text-slate-600">{sec.total}</span>}
                      </p>
                      {sec.group && group === 'all' && sec.total > sec.rows.length && (
                        <button
                          type="button"
                          onMouseDown={(e) => e.preventDefault()}
                          onClick={() => setGroup(sec.group!)}
                          className="text-[10px] text-slate-500 hover:text-accent"
                        >
                          Show all {sec.total} →
                        </button>
                      )}
                    </div>
                    {sec.rows.map((r) => {
                      rowIndex++
                      const i = rowIndex
                      return <ResultRow key={`${sec.key}:${r.item.id}`} r={r} active={i === active} onPick={() => pick(r)} onHover={() => setActive(i)} />
                    })}
                  </div>
                ))
              )}
            </div>

            {/* ---- footer ---- */}
            <div className="flex shrink-0 items-center gap-3 border-t border-edge px-3 py-2 text-[10px] text-slate-500">
              <span>↑↓ move</span>
              <span>↵ open</span>
              {!empty && <span>Tab filter</span>}
              <span>Esc {query ? 'clear' : 'close'}</span>
              {loading && (
                <span className="flex items-center gap-1">
                  <Loader2 size={10} className="animate-spin" /> indexing
                </span>
              )}
              <span className="ml-auto flex items-center gap-3">
                {!empty && <span>{res.total} results</span>}
                <button
                  type="button"
                  onMouseDown={(e) => e.preventDefault()}
                  onClick={() => setHelp((h) => !h)}
                  className={`flex items-center gap-1 hover:text-slate-300 ${help ? 'text-accent' : ''}`}
                >
                  <HelpCircle size={11} /> Syntax
                </button>
                <span>Ctrl+K commands</span>
              </span>
            </div>
          </div>
        </FloatingPortal>
      )}
    </div>
  )
}
