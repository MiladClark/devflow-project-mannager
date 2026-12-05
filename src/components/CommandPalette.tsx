import { useDeferredValue, useEffect, useRef, useState } from 'react'
import { Loader2, Search } from 'lucide-react'
import { useSearchIndex } from '../lib/search/useSearchIndex'
import type { RankedItem } from '../lib/search/match'
import { ResultRow, useCurrentProjectId, useOpenResult, useSearchResults } from './search/searchResults'

/**
 * Ctrl+K — the same index as the top-bar search, tuned for doing things:
 * actions rank first, and an empty query lists the actions for the project
 * you're in (or the global ones).
 */
export function CommandPalette({ open, onClose }: { open: boolean; onClose: () => void }) {
  const [query, setQuery] = useState('')
  const [active, setActive] = useState(0)
  const inputRef = useRef<HTMLInputElement>(null)
  const listRef = useRef<HTMLDivElement>(null)
  const { items, loading } = useSearchIndex(open)
  const currentProjectId = useCurrentProjectId()
  const deferred = useDeferredValue(query)
  // an empty palette shows actions ("> " = actions only)
  const effective = deferred.trim() ? deferred : '>'
  const res = useSearchResults(items, effective, deferred.trim() ? 'all' : 'actions', { currentProjectId, preferActions: true, perGroup: 6, limit: 60 })
  const openResult = useOpenResult()

  useEffect(() => {
    if (open) {
      setQuery('')
      setActive(0)
      setTimeout(() => inputRef.current?.focus(), 0)
    }
  }, [open])

  useEffect(() => setActive(0), [deferred])
  useEffect(() => {
    listRef.current?.querySelector('[data-active]')?.scrollIntoView({ block: 'nearest' })
  }, [active])

  if (!open) return null

  // with no query the "top hit" header is noise: show the action list flat
  const sections = deferred.trim() ? res.sections : [{ key: 'actions', label: currentProjectId ? 'Actions · this project first' : 'Actions', total: res.total, rows: res.flat.slice(0, 40) }]
  const rows: RankedItem[] = sections.flatMap((s) => s.rows)

  function run(r: RankedItem) {
    onClose()
    openResult(r.item)
  }

  function onKeyDown(e: React.KeyboardEvent) {
    if (e.key === 'ArrowDown') {
      e.preventDefault()
      setActive((a) => (a + 1) % Math.max(1, rows.length))
    } else if (e.key === 'ArrowUp') {
      e.preventDefault()
      setActive((a) => (a - 1 + rows.length) % Math.max(1, rows.length))
    } else if (e.key === 'Enter' && rows[active]) {
      e.preventDefault()
      run(rows[active])
    } else if (e.key === 'Escape') {
      onClose()
    }
  }

  let rowIndex = -1

  return (
    <div className="fixed inset-0 z-[90] flex items-start justify-center px-4 pt-[12vh]" role="presentation">
      <div className="app-scrim absolute inset-0" onMouseDown={() => onClose()} aria-hidden />
      <div
        role="dialog"
        aria-modal="true"
        aria-label="Command palette"
        className="app-frost-popover app-dialog animate-pop-in relative flex max-h-[70vh] w-full max-w-2xl flex-col overflow-hidden rounded-2xl border border-edge shadow-2xl"
      >
        <div className="relative shrink-0 border-b border-edge">
          <Search size={15} className="pointer-events-none absolute top-3.5 left-4 text-slate-500" />
          <input
            ref={inputRef}
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={onKeyDown}
            placeholder="Run a command or jump anywhere…  (type:, is:running, port:3000)"
            spellCheck={false}
            className="w-full bg-transparent py-3 pr-10 pl-11 text-sm text-slate-200 placeholder-slate-500 outline-none"
          />
          {loading && <Loader2 size={14} className="absolute top-3.5 right-4 animate-spin text-slate-500" />}
        </div>
        <div ref={listRef} className="min-h-0 flex-1 overflow-y-auto p-1.5">
          {rows.length === 0 && <p className="px-3 py-3 text-sm text-slate-500">No matching commands or results.</p>}
          {sections.map((sec) => (
            <div key={sec.key} className="mb-1">
              <p className="px-2.5 pt-2 pb-1 text-[10px] font-semibold tracking-wider text-slate-500 uppercase">
                {sec.label}
                {sec.key !== 'top' && sec.total > sec.rows.length && <span className="ml-1.5 text-slate-600">{sec.rows.length} of {sec.total}</span>}
              </p>
              {sec.rows.map((r) => {
                rowIndex++
                const i = rowIndex
                return <ResultRow key={`${sec.key}:${r.item.id}`} r={r} dense active={i === active} onPick={() => run(r)} onHover={() => setActive(i)} />
              })}
            </div>
          ))}
        </div>
        <div className="flex shrink-0 items-center gap-4 border-t border-edge px-4 py-2 text-[11px] text-slate-500">
          <span>↑↓ navigate</span>
          <span>↵ run</span>
          <span>Esc close</span>
          <span className="ml-auto">/ full search · Ctrl+/ shortcuts</span>
        </div>
      </div>
    </div>
  )
}
