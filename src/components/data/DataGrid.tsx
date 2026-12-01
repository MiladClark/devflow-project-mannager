/**
 * Virtualised data grid: sticky header + row-number gutter, resizable columns
 * (drag / double-click to fit), typed cell rendering, keyboard navigation,
 * row selection, inline editing hooks and a context menu. Renders only the
 * visible rows, so 10k-row result sets scroll at 60 fps.
 */
import { memo, useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type ReactNode } from 'react'
import { ArrowDown, ArrowUp, KeyRound, Link2 } from 'lucide-react'
import type { CellValue } from '../../shared/data'
import { CAT_COLOR, CAT_ICON, CellView, cellRaw, isNumericCell, type ColCat } from './cells'
import { useContextMenu, type MenuItemDef } from './ui'

export interface GridColumn {
  name: string
  dataType: string | null
  cat: ColCat
  pk?: boolean
  fk?: string | null
}

export type RowMark = 'insert' | 'delete' | 'edit' | undefined

export interface GridProps {
  /** remembers column widths across re-renders/tabs */
  gridKey: string
  columns: GridColumn[]
  rowCount: number
  cellAt: (row: number, col: number) => CellValue
  /** 1-based number shown in the gutter (page offset aware) */
  rowNumber?: (row: number) => ReactNode
  rowMark?: (row: number) => RowMark
  cellChanged?: (row: number, col: number) => boolean
  sort?: { column: string; dir: 'asc' | 'desc' } | null
  onSort?: (column: string) => void
  /** start editing a cell (editable grids) */
  onEdit?: (row: number, col: number) => void
  /** open the value viewer (read-only grids, or long values) */
  onOpenValue?: (row: number, col: number) => void
  /** extra items for the context menu */
  menuItems?: (ctx: { row: number | null; col: number | null; rows: number[] }) => MenuItemDef[]
  selectedRows: Set<number>
  onSelectedRowsChange: (rows: Set<number>) => void
  active: { row: number; col: number } | null
  onActiveChange: (a: { row: number; col: number } | null) => void
  onCopy?: (rows: number[], cell: { row: number; col: number } | null) => void
  onDeleteRows?: (rows: number[]) => void
  /** inline editor element rendered over the active cell */
  editor?: ReactNode
  editing?: { row: number; col: number } | null
  empty?: ReactNode
  className?: string
}

const ROW_H = 28
const GUTTER = 56
const OVERSCAN = 14
const widthMemory = new Map<string, number[]>()

function defaultWidth(c: GridColumn): number {
  const head = c.name.length * 7.4 + 54
  const base =
    c.cat === 'number'
      ? 110
      : c.cat === 'bool'
        ? 86
        : c.cat === 'date'
          ? 196
          : c.cat === 'uuid'
            ? 300
            : c.cat === 'json'
              ? 260
              : c.cat === 'binary'
                ? 170
                : 180
  return Math.round(Math.min(380, Math.max(base, head)))
}

export const DataGrid = memo(function DataGrid(p: GridProps) {
  const scrollRef = useRef<HTMLDivElement>(null)
  const [viewport, setViewport] = useState({ top: 0, height: 600, left: 0, width: 1000 })
  const [widths, setWidths] = useState<number[]>(() => {
    const mem = widthMemory.get(p.gridKey)
    return p.columns.map((c, i) => mem?.[i] ?? defaultWidth(c))
  })
  const anchorRow = useRef<number | null>(null)
  const ctx = useContextMenu()
  const gridId = useId()
  const cellId = (r: number, c: number) => `${gridId}-r${r}c${c}`

  // columns changed (different query result) → recompute widths before paint (no frame with stale widths)
  const colSig = p.columns.map((c) => `${c.name}:${c.cat}`).join('|')
  useLayoutEffect(() => {
    const mem = widthMemory.get(p.gridKey)
    setWidths(p.columns.map((c, i) => (mem && mem.length === p.columns.length ? mem[i] : defaultWidth(c))))
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [colSig, p.gridKey])

  useLayoutEffect(() => {
    const el = scrollRef.current
    if (!el) return
    const measure = () => setViewport({ top: el.scrollTop, height: el.clientHeight, left: el.scrollLeft, width: el.clientWidth })
    measure()
    const ro = new ResizeObserver(measure)
    ro.observe(el)
    return () => ro.disconnect()
  }, [])

  const onScroll = useCallback(() => {
    const el = scrollRef.current
    if (!el) return
    setViewport((v) => (v.top === el.scrollTop && v.left === el.scrollLeft ? v : { ...v, top: el.scrollTop, left: el.scrollLeft }))
  }, [])

  const offsets = useMemo(() => {
    const out: number[] = []
    let x = GUTTER
    for (const w of widths) {
      out.push(x)
      x += w
    }
    return { lefts: out, total: x }
  }, [widths])

  const first = Math.max(0, Math.floor(viewport.top / ROW_H) - OVERSCAN)
  const last = Math.min(p.rowCount, Math.ceil((viewport.top + viewport.height) / ROW_H) + OVERSCAN)

  // horizontal window — skip off-screen columns on wide tables
  let c0 = 0
  let c1 = p.columns.length
  if (p.columns.length > 24) {
    const left = viewport.left - 400
    const right = viewport.left + viewport.width + 400
    c0 = Math.max(0, offsets.lefts.findIndex((x, i) => x + widths[i] >= left))
    const lastIdx = offsets.lefts.findIndex((x) => x > right)
    c1 = lastIdx === -1 ? p.columns.length : lastIdx
  }

  // ------------------------------------------------------------ resizing

  function startResize(e: React.PointerEvent, i: number) {
    e.preventDefault()
    e.stopPropagation()
    const startX = e.clientX
    const startW = widths[i]
    const el = e.currentTarget as HTMLElement
    el.setPointerCapture(e.pointerId)
    const move = (ev: PointerEvent) => {
      const w = Math.max(56, Math.min(1200, startW + ev.clientX - startX))
      setWidths((ws) => {
        const next = [...ws]
        next[i] = w
        widthMemory.set(p.gridKey, next)
        return next
      })
    }
    const up = () => {
      el.removeEventListener('pointermove', move)
      el.removeEventListener('pointerup', up)
      el.removeEventListener('pointercancel', up)
    }
    el.addEventListener('pointermove', move)
    el.addEventListener('pointerup', up)
    el.addEventListener('pointercancel', up)
  }

  function autoFit(i: number) {
    const sample = Math.min(p.rowCount, 400)
    let maxLen = p.columns[i].name.length + 4
    for (let r = Math.max(0, first); r < Math.min(p.rowCount, first + sample); r++) {
      const raw = cellRaw(p.cellAt(r, i))
      maxLen = Math.max(maxLen, Math.min(120, (raw ?? 'NULL').length))
    }
    const w = Math.max(64, Math.min(900, Math.round(maxLen * 7.3 + 28)))
    setWidths((ws) => {
      const next = [...ws]
      next[i] = w
      widthMemory.set(p.gridKey, next)
      return next
    })
  }

  // ------------------------------------------------------------ navigation

  const scrollToCell = useCallback(
    (row: number, col: number) => {
      const el = scrollRef.current
      if (!el) return
      const top = row * ROW_H
      const headH = ROW_H + 2
      if (top < el.scrollTop) el.scrollTop = top
      else if (top + ROW_H > el.scrollTop + el.clientHeight - headH) el.scrollTop = top + ROW_H - el.clientHeight + headH
      const left = offsets.lefts[col] ?? 0
      const w = widths[col] ?? 100
      if (left - GUTTER < el.scrollLeft) el.scrollLeft = left - GUTTER
      else if (left + w > el.scrollLeft + el.clientWidth) el.scrollLeft = left + w - el.clientWidth
    },
    [offsets, widths],
  )

  const setActive = (row: number, col: number) => {
    const r = Math.max(0, Math.min(p.rowCount - 1, row))
    const c = Math.max(0, Math.min(p.columns.length - 1, col))
    if (p.rowCount === 0) return
    p.onActiveChange({ row: r, col: c })
    scrollToCell(r, c)
  }

  function onKeyDown(e: React.KeyboardEvent) {
    if (p.editing) return
    const a = p.active
    const page = Math.max(1, Math.floor((scrollRef.current?.clientHeight ?? 300) / ROW_H) - 2)
    const mod = e.ctrlKey || e.metaKey
    switch (e.key) {
      case 'ArrowDown':
        e.preventDefault()
        setActive(a ? (mod ? p.rowCount - 1 : a.row + 1) : 0, a?.col ?? 0)
        if (e.shiftKey && a) extendRows(a.row, Math.min(p.rowCount - 1, a.row + 1))
        return
      case 'ArrowUp':
        e.preventDefault()
        setActive(a ? (mod ? 0 : a.row - 1) : 0, a?.col ?? 0)
        if (e.shiftKey && a) extendRows(a.row, Math.max(0, a.row - 1))
        return
      case 'ArrowRight':
        e.preventDefault()
        setActive(a?.row ?? 0, a ? (mod ? p.columns.length - 1 : a.col + 1) : 0)
        return
      case 'ArrowLeft':
        e.preventDefault()
        setActive(a?.row ?? 0, a ? (mod ? 0 : a.col - 1) : 0)
        return
      case 'Tab': {
        if (!a) return
        const next = a.col + (e.shiftKey ? -1 : 1)
        // past the first / last column, Tab leaves the grid (no keyboard trap)
        if (next < 0 || next >= p.columns.length) return
        e.preventDefault()
        setActive(a.row, next)
        return
      }
      case 'Home':
        e.preventDefault()
        setActive(mod ? 0 : (a?.row ?? 0), 0)
        return
      case 'End':
        e.preventDefault()
        setActive(mod ? p.rowCount - 1 : (a?.row ?? 0), p.columns.length - 1)
        return
      case 'PageDown':
        e.preventDefault()
        setActive((a?.row ?? 0) + page, a?.col ?? 0)
        return
      case 'PageUp':
        e.preventDefault()
        setActive((a?.row ?? 0) - page, a?.col ?? 0)
        return
      case 'Enter':
      case 'F2':
        if (!a) return
        e.preventDefault()
        if (p.onEdit) p.onEdit(a.row, a.col)
        else p.onOpenValue?.(a.row, a.col)
        return
      case ' ':
        if (!a || !e.shiftKey) return
        e.preventDefault()
        toggleRow(a.row, false)
        return
      case 'Escape':
        if (p.selectedRows.size) {
          e.preventDefault()
          p.onSelectedRowsChange(new Set())
        }
        return
      case 'Delete':
        if (p.onDeleteRows) {
          const rows = p.selectedRows.size ? [...p.selectedRows] : a ? [a.row] : []
          if (rows.length) {
            e.preventDefault()
            p.onDeleteRows(rows)
          }
        }
        return
    }
    if (mod && e.key.toLowerCase() === 'c') {
      e.preventDefault()
      p.onCopy?.(p.selectedRows.size ? [...p.selectedRows].sort((x, y) => x - y) : [], a)
    } else if (mod && e.key.toLowerCase() === 'a') {
      e.preventDefault()
      p.onSelectedRowsChange(new Set(Array.from({ length: p.rowCount }, (_, i) => i)))
    }
  }

  function extendRows(from: number, to: number) {
    const anchor = anchorRow.current ?? from
    anchorRow.current = anchor
    const lo = Math.min(anchor, to)
    const hi = Math.max(anchor, to)
    p.onSelectedRowsChange(new Set(Array.from({ length: hi - lo + 1 }, (_, i) => lo + i)))
  }

  function toggleRow(row: number, exclusive: boolean) {
    const next = exclusive ? new Set<number>() : new Set(p.selectedRows)
    if (next.has(row) && !exclusive) next.delete(row)
    else next.add(row)
    anchorRow.current = row
    p.onSelectedRowsChange(next)
  }

  function onGutterClick(e: React.MouseEvent, row: number) {
    // the gutter suppresses mousedown focus (no text selection) — keep keyboard navigation working
    scrollRef.current?.focus({ preventScroll: true })
    if (e.shiftKey && anchorRow.current != null) {
      extendRows(anchorRow.current, row)
      return
    }
    toggleRow(row, !(e.ctrlKey || e.metaKey) && !(p.selectedRows.size === 1 && p.selectedRows.has(row)))
    p.onActiveChange({ row, col: p.active?.col ?? 0 })
  }

  function openMenu(e: React.MouseEvent, row: number | null, col: number | null) {
    if (!p.menuItems) return
    e.preventDefault()
    if (row != null) {
      if (!p.selectedRows.has(row)) p.onSelectedRowsChange(new Set())
      p.onActiveChange({ row, col: col ?? 0 })
    }
    const rows = row != null && p.selectedRows.has(row) ? [...p.selectedRows].sort((a, b) => a - b) : row != null ? [row] : []
    ctx.open(e, p.menuItems({ row, col, rows }))
  }

  // the rows were replaced (page loaded, refresh) — an open context menu targets row indexes of the old data
  const closeMenu = ctx.close
  useEffect(() => closeMenu(), [p.cellAt, closeMenu])

  // keep the active cell visible when the data changes under it
  useEffect(() => {
    if (p.active && p.active.row >= p.rowCount) p.onActiveChange(p.rowCount ? { row: p.rowCount - 1, col: p.active.col } : null)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [p.rowCount])

  const rowsEls: ReactNode[] = []
  for (let r = first; r < last; r++) {
    const mark = p.rowMark?.(r)
    const sel = p.selectedRows.has(r)
    rowsEls.push(
      <div
        key={r}
        role="row"
        aria-rowindex={r + 2}
        aria-selected={sel}
        className={`dg-row${r % 2 ? ' dg-row-odd' : ''}${sel ? ' dg-row-sel' : ''}${mark ? ` dg-row-${mark}` : ''}`}
        style={{ top: r * ROW_H + ROW_H, width: offsets.total }}
        onContextMenu={(e) => openMenu(e, r, null)}
      >
        <div className="dg-gutter" role="rowheader" onMouseDown={(e) => e.preventDefault()} onClick={(e) => onGutterClick(e, r)} title="Select row (Ctrl/Shift for more)">
          {mark === 'insert' ? <span className="text-emerald-400">+</span> : mark === 'delete' ? <span className="text-rose-400">−</span> : (p.rowNumber?.(r) ?? r + 1)}
        </div>
        {c0 > 0 && <div style={{ width: offsets.lefts[c0] - GUTTER, flexShrink: 0 }} />}
        {p.columns.slice(c0, c1).map((c, j) => {
          const ci = c0 + j
          const v = p.cellAt(r, ci)
          const isActive = p.active?.row === r && p.active.col === ci
          const changed = p.cellChanged?.(r, ci)
          return (
            <div
              key={ci}
              id={isActive ? cellId(r, ci) : undefined}
              role="gridcell"
              aria-colindex={ci + 2}
              aria-selected={isActive}
              className={`dg-cell${isNumericCell(v) ? ' dg-num' : ''}${isActive ? ' dg-active' : ''}${changed ? ' dg-changed' : ''}`}
              style={{ width: widths[ci] }}
              onMouseDown={(e) => {
                if (e.button !== 0) return
                if (e.shiftKey && p.active) {
                  e.preventDefault()
                  extendRows(p.active.row, r)
                } else anchorRow.current = r
                p.onActiveChange({ row: r, col: ci })
              }}
              onDoubleClick={() => (p.onEdit ? p.onEdit(r, ci) : p.onOpenValue?.(r, ci))}
              onContextMenu={(e) => {
                e.stopPropagation()
                openMenu(e, r, ci)
              }}
              title={undefined}
            >
              {p.editing && p.editing.row === r && p.editing.col === ci ? p.editor : <CellView v={v} cat={c.cat} />}
            </div>
          )
        })}
      </div>,
    )
  }

  return (
    <div
      ref={scrollRef}
      className={`dg-scroll ${p.className ?? ''}`}
      onScroll={onScroll}
      tabIndex={0}
      role="grid"
      aria-rowcount={p.rowCount + 1}
      aria-colcount={p.columns.length + 1}
      aria-multiselectable
      // screen readers follow the active cell (focus stays on the grid itself)
      aria-activedescendant={p.active && p.active.row >= first && p.active.row < last && p.active.col >= c0 && p.active.col < c1 ? cellId(p.active.row, p.active.col) : undefined}
      onKeyDown={onKeyDown}
      onContextMenu={(e) => {
        if (e.target === e.currentTarget) openMenu(e, null, null)
      }}
    >
      <div className="dg-canvas" style={{ height: (p.rowCount + 1) * ROW_H, width: offsets.total } as CSSProperties}>
        <div className="dg-head" role="row" aria-rowindex={1} style={{ width: offsets.total }}>
          <div className="dg-gutter dg-gutter-head" role="columnheader">
            #
          </div>
          {c0 > 0 && <div style={{ width: offsets.lefts[c0] - GUTTER, flexShrink: 0 }} />}
          {p.columns.slice(c0, c1).map((c, j) => {
            const ci = c0 + j
            const Icon = c.pk ? KeyRound : c.fk ? Link2 : CAT_ICON[c.cat]
            const sorted = p.sort?.column === c.name ? p.sort.dir : null
            return (
              <div
                key={ci}
                role="columnheader"
                aria-sort={sorted === 'asc' ? 'ascending' : sorted === 'desc' ? 'descending' : 'none'}
                className={`dg-hcell${p.onSort ? ' dg-sortable' : ''}`}
                style={{ width: widths[ci] }}
                onClick={() => p.onSort?.(c.name)}
                onContextMenu={(e) => openMenu(e, null, ci)}
                title={`${c.name}${c.dataType ? ` · ${c.dataType}` : ''}${c.pk ? ' · primary key' : ''}${c.fk ? ` · → ${c.fk}` : ''}${p.onSort ? '\nClick to sort' : ''}`}
              >
                <Icon size={12} className="shrink-0" style={{ color: c.pk ? 'var(--cell-bin)' : c.fk ? 'var(--cell-date)' : CAT_COLOR[c.cat] }} />
                <span className="min-w-0 truncate">{c.name}</span>
                {sorted && (sorted === 'asc' ? <ArrowUp size={12} className="ml-auto shrink-0 text-accent" /> : <ArrowDown size={12} className="ml-auto shrink-0 text-accent" />)}
                <span
                  className="dg-resize"
                  onPointerDown={(e) => startResize(e, ci)}
                  onDoubleClick={(e) => {
                    e.stopPropagation()
                    autoFit(ci)
                  }}
                  onClick={(e) => e.stopPropagation()}
                  title="Drag to resize · double-click to fit"
                />
              </div>
            )
          })}
        </div>
        {rowsEls}
      </div>
      {p.rowCount === 0 && p.empty && <div className="dg-empty">{p.empty}</div>}
      {ctx.element}
    </div>
  )
})
