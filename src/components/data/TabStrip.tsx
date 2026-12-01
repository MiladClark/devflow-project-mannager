import { useEffect, useRef, useState } from 'react'
import { Code2, FileJson, KeyRound, Plus, Server, SquareTerminal, Table2, Eye, Layers, X, Pin, Copy, XCircle } from 'lucide-react'
import { confirmCloseTabs, useData, type WorkTab } from '../../state/data'
import { engineMeta } from '../../lib/data-format'
import type { DataSource } from '../../shared/data'
import { EngineGlyph } from './EngineLogo'
import { Menu, useContextMenu, type MenuItemDef } from './ui'
import { newQuery, shellName } from './actions'

export function tabLabel(t: WorkTab, src: DataSource | undefined): { title: string; sub: string } {
  switch (t.kind) {
    case 'server':
      return { title: src?.name ?? 'Server', sub: src ? engineMeta(src.engine).label : '' }
    case 'table':
      return { title: t.object, sub: [t.database, t.schema && t.schema !== t.database ? t.schema : null].filter(Boolean).join(' · ') }
    case 'query':
      return { title: t.title, sub: `${src?.name ?? ''} · ${t.database}` }
    case 'redis':
      return { title: `db${t.db}`, sub: src?.name ?? 'Redis' }
    case 'mongo':
      return { title: t.collection, sub: t.database }
    case 'shell':
      return { title: src ? shellName(src) : 'Shell', sub: `${src?.name ?? ''}${t.database ? ` · ${t.database}` : ''}` }
  }
}

function TabIcon({ t, src }: { t: WorkTab; src?: DataSource }) {
  const cls = 'shrink-0'
  switch (t.kind) {
    case 'server':
      return src ? <EngineGlyph engine={src.engine} size={13} /> : <Server size={13} className={cls} />
    case 'table':
      return t.objectKind === 'view' ? <Eye size={13} className="shrink-0 text-violet-300" /> : t.objectKind === 'materialized-view' ? <Layers size={13} className="shrink-0 text-violet-300" /> : <Table2 size={13} className="shrink-0 text-accent/80" />
    case 'query':
      return <Code2 size={13} className="shrink-0 text-amber-400" />
    case 'redis':
      return <KeyRound size={13} className="shrink-0" style={{ color: 'var(--eng-redis)' }} />
    case 'mongo':
      return <FileJson size={13} className="shrink-0" style={{ color: 'var(--eng-mongodb)' }} />
    case 'shell':
      return <SquareTerminal size={13} className="shrink-0 text-emerald-400" />
  }
}

/** Workspace tabs: click, middle-click close, drag to reorder, context menu, overflow scroll. */
export function TabStrip() {
  const tabs = useData((s) => s.tabs)
  const active = useData((s) => s.active)
  const sources = useData((s) => s.sources)
  const conn = useData((s) => s.conn)
  const st = useData.getState
  const ctx = useContextMenu()
  const scroller = useRef<HTMLDivElement>(null)
  const [dragFrom, setDragFrom] = useState<number | null>(null)
  const [dropAt, setDropAt] = useState<number | null>(null)
  const plusRef = useRef<HTMLButtonElement>(null)
  const [plusOpen, setPlusOpen] = useState(false)

  // keep the active tab in view
  useEffect(() => {
    const el = scroller.current?.querySelector<HTMLElement>(`[data-tab="${active}"]`)
    el?.scrollIntoView({ block: 'nearest', inline: 'nearest' })
  }, [active, tabs.length])

  /** close after confirming unapplied table edits */
  const close = (ids: string[], run: () => void) => void confirmCloseTabs(ids).then((ok) => ok && run())
  const closeOne = (id: string) => close([id], () => st().closeTab(id))

  function menuFor(t: WorkTab, i: number): MenuItemDef[] {
    const items: MenuItemDef[] = [{ label: 'Close', icon: <X size={13} />, hint: 'Ctrl+W', onSelect: () => closeOne(t.id) }]
    if (tabs.length > 1) items.push({ label: 'Close others', icon: <XCircle size={13} />, onSelect: () => close(tabs.filter((x) => x.id !== t.id).map((x) => x.id), () => st().closeOthers(t.id)) })
    if (i < tabs.length - 1) {
      const right = tabs.slice(i + 1).map((x) => x.id)
      items.push({ label: 'Close tabs to the right', onSelect: () => close(right, () => right.forEach((id) => st().closeTab(id))) })
    }
    items.push({ label: 'Close all', onSelect: () => close(tabs.map((x) => x.id), () => st().closeAll()) })
    if (t.preview) items.push({ separator: true }, { label: 'Keep open', icon: <Pin size={13} />, onSelect: () => st().pinTab(t.id) })
    if (t.kind === 'query')
      items.push({ separator: true }, { label: 'Duplicate', icon: <Copy size={13} />, onSelect: () => st().openTab({ kind: 'query', sourceId: t.sourceId, database: t.database, sql: t.sql, title: `${t.title} (copy)` }) })
    return items
  }

  const sqlSources = sources.filter((s) => engineMeta(s.engine).sql && s.status !== 'stopped')
  const plusItems: MenuItemDef[] = sqlSources.length
    ? [
        { heading: true, label: 'New query on…' },
        ...sqlSources.map((s) => ({
          key: s.id,
          label: s.name,
          icon: <EngineGlyph engine={s.engine} size={13} />,
          hint: conn[s.id]?.status === 'connected' ? '●' : undefined,
          onSelect: () => void newQuery(s),
        })),
      ]
    : [{ label: 'No running SQL source', disabled: true }]

  return (
    <div className="flex h-[34px] shrink-0 items-stretch border-b border-edge bg-panel2/60">
      <div
        ref={scroller}
        role="tablist"
        aria-label="Open items"
        className="flex min-w-0 flex-1 items-stretch overflow-x-auto [scrollbar-width:none] [&::-webkit-scrollbar]:hidden"
        onWheel={(e) => {
          if (scroller.current && Math.abs(e.deltaY) > Math.abs(e.deltaX)) scroller.current.scrollLeft += e.deltaY
        }}
      >
        {tabs.map((t, i) => {
          const src = sources.find((s) => s.id === t.sourceId)
          const { title, sub } = tabLabel(t, src)
          const isActive = t.id === active
          return (
            <div
              key={t.id}
              data-tab={t.id}
              role="tab"
              aria-selected={isActive}
              tabIndex={isActive ? 0 : -1}
              title={`${title}${sub ? `\n${sub}` : ''}${t.preview ? '\nPreview — opening another item replaces it; double-click to keep' : ''}`}
              draggable
              onDragStart={(e) => {
                setDragFrom(i)
                e.dataTransfer.effectAllowed = 'move'
                e.dataTransfer.setData('text/plain', t.id)
              }}
              onDragOver={(e) => {
                if (dragFrom == null) return
                e.preventDefault()
                setDropAt(i)
              }}
              onDragEnd={() => {
                setDragFrom(null)
                setDropAt(null)
              }}
              onDrop={(e) => {
                e.preventDefault()
                if (dragFrom != null && dropAt != null) st().moveTab(dragFrom, dropAt)
                setDragFrom(null)
                setDropAt(null)
              }}
              onClick={() => st().setActive(t.id)}
              onDoubleClick={() => t.preview && st().pinTab(t.id)}
              onMouseDown={(e) => {
                if (e.button === 1) e.preventDefault()
              }}
              onAuxClick={(e) => {
                if (e.button === 1) {
                  e.preventDefault()
                  closeOne(t.id)
                }
              }}
              onContextMenu={(e) => ctx.open(e, menuFor(t, i))}
              onKeyDown={(e) => {
                if (e.key === 'ArrowRight' || e.key === 'ArrowLeft') {
                  e.preventDefault()
                  const next = tabs[(i + (e.key === 'ArrowRight' ? 1 : -1) + tabs.length) % tabs.length]
                  st().setActive(next.id)
                  ;(scroller.current?.querySelector<HTMLElement>(`[data-tab="${next.id}"]`) as HTMLElement | null)?.focus()
                } else if (e.key === 'Delete') closeOne(t.id)
              }}
              className={`dx-tab ${isActive ? 'dx-tab-active' : ''} ${t.preview ? 'dx-tab-preview' : ''} ${dropAt === i && dragFrom !== i ? 'shadow-[inset_2px_0_0_var(--color-accent)]' : ''} ${dragFrom === i ? 'opacity-50' : ''}`}
            >
              <TabIcon t={t} src={src} />
              <span className="flex min-w-0 flex-col leading-tight">
                <span className="dx-tab-title truncate">{title}</span>
              </span>
              {sub && <span className="hidden max-w-[7rem] truncate text-[10.5px] text-slate-500 2xl:inline">{sub}</span>}
              <button
                type="button"
                tabIndex={-1}
                className="dx-tab-close"
                aria-label={`Close ${title}`}
                onClick={(e) => {
                  e.stopPropagation()
                  closeOne(t.id)
                }}
              >
                <X size={13} />
              </button>
            </div>
          )
        })}
      </div>
      <button
        ref={plusRef}
        type="button"
        onClick={() => setPlusOpen((o) => !o)}
        className="flex w-9 shrink-0 items-center justify-center border-l border-edge text-slate-400 hover:bg-panel hover:text-slate-200"
        title="New query"
        aria-label="New query"
        aria-haspopup="menu"
      >
        <Plus size={15} />
      </button>
      <Menu open={plusOpen} anchor={plusRef.current} onClose={() => setPlusOpen(false)} items={plusItems} placement="bottom-end" width={240} ignoreRefs={[plusRef]} />
      {ctx.element}
    </div>
  )
}
