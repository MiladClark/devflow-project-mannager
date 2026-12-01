import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type CSSProperties,
  type FocusEvent as ReactFocusEvent,
  type PointerEvent as ReactPointerEvent,
} from 'react'
import { NavLink } from 'react-router-dom'
import { GripVertical, Pin, PinOff } from 'lucide-react'
import { useGuestLock } from '../lib/guest'
import { getSidebarPinned, setSidebarPinned } from '../lib/sidebar'
import {
  computeDropIndexFromLayout,
  computeSectionShifts,
  measureSectionLayout,
  reorderByDropIndex,
  type SectionLayout,
} from '../lib/sidebar-drag'
import { getOrderedNavGroups, setNavGroupOrder } from '../lib/sidebar-nav-order'

/** Hover intent — a pointer just passing across the rail must not pop it open. */
const SIDEBAR_OPEN_DELAY_MS = 120
const SIDEBAR_CLOSE_DELAY_MS = 250
const DRAG_THRESHOLD_PX = 8

/** Stagger index for the label/title reveal (CSS reads --sb-i). */
function staggerStyle(index: number): CSSProperties {
  return { '--sb-i': index } as CSSProperties
}

type DragSession = {
  active: boolean
  dragging: boolean
  groupId: string
  fromIndex: number
  startY: number
  pointerId: number
  dragHeight: number
  layout: SectionLayout | null
  dropIndex: number
}

/**
 * Icon rail that expands on hover (overlaying the page, no layout shift) or
 * stays open when pinned (reserves its width). Geometry is constant between
 * states — icons never move; labels and group titles only fade/slide in.
 */
export function Sidebar() {
  const { guardGuest } = useGuestLock()
  const [pinned, setPinned] = useState(getSidebarPinned)
  const [hoverOpen, setHoverOpen] = useState(false)
  const [groups, setGroups] = useState(getOrderedNavGroups)
  const [dragId, setDragId] = useState<string | null>(null)
  const [dragOffsetY, setDragOffsetY] = useState(0)
  const [sectionShifts, setSectionShifts] = useState<Record<string, number>>({})

  const asideRef = useRef<HTMLElement>(null)
  const pointerInside = useRef(false)
  const openTimer = useRef<ReturnType<typeof setTimeout> | null>(null)
  const closeTimer = useRef<ReturnType<typeof setTimeout> | null>(null)
  const isDragging = useRef(false)
  const dragSession = useRef<DragSession>({
    active: false,
    dragging: false,
    groupId: '',
    fromIndex: -1,
    startY: 0,
    pointerId: -1,
    dragHeight: 0,
    layout: null,
    dropIndex: -1,
  })
  const sectionRefs = useRef(new Map<string, HTMLElement>())

  const expanded = pinned || hoverOpen
  const overlay = hoverOpen && !pinned

  let itemIndex = 0

  const clearOpenTimer = () => {
    if (openTimer.current) {
      clearTimeout(openTimer.current)
      openTimer.current = null
    }
  }

  const clearCloseTimer = () => {
    if (closeTimer.current) {
      clearTimeout(closeTimer.current)
      closeTimer.current = null
    }
  }

  const scheduleClose = useCallback(() => {
    clearCloseTimer()
    if (pinned || isDragging.current) return
    closeTimer.current = setTimeout(() => {
      setHoverOpen(false)
      closeTimer.current = null
    }, SIDEBAR_CLOSE_DELAY_MS)
  }, [pinned])

  const getSectionElements = useCallback(() => {
    return groups.map((g) => sectionRefs.current.get(g.id)).filter((el): el is HTMLElement => el != null)
  }, [groups])

  const updateShifts = useCallback(
    (fromIndex: number, drop: number, dragHeight: number) => {
      const ids = groups.map((g) => g.id)
      setSectionShifts(computeSectionShifts(ids, fromIndex, drop, dragHeight))
    },
    [groups],
  )

  const resetDragVisuals = useCallback(() => {
    setDragId(null)
    setDragOffsetY(0)
    setSectionShifts({})
  }, [])

  const finishDrag = useCallback(
    (dropAt: number | null) => {
      const session = dragSession.current
      if (session.dragging && dropAt != null) {
        const fromIndex = groups.findIndex((g) => g.id === session.groupId)
        if (fromIndex !== -1) {
          const next = reorderByDropIndex(groups, fromIndex, dropAt)
          if (next !== groups) {
            setGroups(next)
            setNavGroupOrder(next.map((g) => g.id))
          }
        }
      }

      session.active = false
      session.dragging = false
      session.layout = null
      session.dropIndex = -1
      isDragging.current = false
      resetDragVisuals()
      if (!pointerInside.current) scheduleClose()
    },
    [groups, resetDragVisuals, scheduleClose],
  )

  const resolveDropIndex = (clientY: number, session: DragSession): number => {
    if (!session.layout) return session.fromIndex
    return computeDropIndexFromLayout(clientY, session.layout, session.fromIndex)
  }

  const onTitlePointerDown = (e: ReactPointerEvent<HTMLElement>, groupId: string) => {
    if (!expanded || e.button !== 0) return
    const fromIndex = groups.findIndex((g) => g.id === groupId)
    if (fromIndex === -1) return
    dragSession.current = {
      active: true,
      dragging: false,
      groupId,
      fromIndex,
      startY: e.clientY,
      pointerId: e.pointerId,
      dragHeight: 0,
      layout: null,
      dropIndex: fromIndex,
    }
  }

  const onTitlePointerMove = (e: ReactPointerEvent<HTMLElement>) => {
    const session = dragSession.current
    if (!session.active || e.pointerId !== session.pointerId) return

    if (!session.dragging && Math.abs(e.clientY - session.startY) > DRAG_THRESHOLD_PX) {
      const sections = getSectionElements()
      // Snapshot BEFORE any translateY preview so hit-testing stays stable
      const layout = measureSectionLayout(sections)
      const dragHeight = layout.heights[session.fromIndex] ?? 0
      session.dragging = true
      session.dragHeight = dragHeight
      session.layout = layout
      session.dropIndex = session.fromIndex
      isDragging.current = true
      setDragId(session.groupId)
      clearCloseTimer()
      e.currentTarget.setPointerCapture(e.pointerId)
    }

    if (session.dragging && session.layout) {
      e.preventDefault()
      const offsetY = e.clientY - session.startY
      setDragOffsetY(offsetY)
      const drop = resolveDropIndex(e.clientY, session)
      session.dropIndex = drop
      updateShifts(session.fromIndex, drop, session.dragHeight)
    }
  }

  const onTitlePointerUp = (e: ReactPointerEvent<HTMLElement>) => {
    const session = dragSession.current
    if (!session.active || e.pointerId !== session.pointerId) return

    const finalDrop = session.dragging ? (session.layout ? resolveDropIndex(e.clientY, session) : session.dropIndex) : null
    if (e.currentTarget.hasPointerCapture(e.pointerId)) {
      e.currentTarget.releasePointerCapture(e.pointerId)
    }
    finishDrag(finalDrop)
  }

  const onTitlePointerCancel = (e: ReactPointerEvent<HTMLElement>) => {
    const session = dragSession.current
    if (!session.active || e.pointerId !== session.pointerId) return
    if (e.currentTarget.hasPointerCapture(e.pointerId)) {
      e.currentTarget.releasePointerCapture(e.pointerId)
    }
    finishDrag(null)
  }

  function onMouseEnter() {
    pointerInside.current = true
    clearCloseTimer()
    if (pinned || hoverOpen) {
      // already open — remember the hover so un-pinning keeps it as an overlay
      setHoverOpen(true)
      return
    }
    clearOpenTimer()
    openTimer.current = setTimeout(() => {
      openTimer.current = null
      if (pointerInside.current) setHoverOpen(true)
    }, SIDEBAR_OPEN_DELAY_MS)
  }

  function onMouseLeave() {
    pointerInside.current = false
    clearOpenTimer()
    if (!isDragging.current) scheduleClose()
  }

  // keyboard users: tabbing into the rail opens it, tabbing out closes it
  function onFocusIn(e: ReactFocusEvent<HTMLElement>) {
    const target = e.target as HTMLElement
    if (!target.matches(':focus-visible')) return
    clearCloseTimer()
    clearOpenTimer()
    setHoverOpen(true)
  }

  function onFocusOut(e: ReactFocusEvent<HTMLElement>) {
    const next = e.relatedTarget as Node | null
    if (next && asideRef.current?.contains(next)) return
    if (!pointerInside.current) scheduleClose()
  }

  useEffect(() => {
    setSidebarPinned(pinned)
    if (pinned) {
      clearCloseTimer()
    } else if (!pointerInside.current) {
      scheduleClose()
    }
  }, [pinned, scheduleClose])

  useEffect(
    () => () => {
      clearCloseTimer()
      clearOpenTimer()
    },
    [],
  )

  return (
    <div className={`app-sidebar-slot${pinned ? ' app-sidebar-slot-pinned' : ''}`}>
      <aside
        ref={asideRef}
        className={`app-sidebar${expanded ? ' app-sidebar-expanded' : ''}${pinned ? ' app-sidebar-pinned' : ''}${
          overlay ? ' app-sidebar-overlay' : ''
        }${dragId ? ' app-sidebar-reordering' : ''}`}
        onMouseEnter={onMouseEnter}
        onMouseLeave={onMouseLeave}
        onFocus={onFocusIn}
        onBlur={onFocusOut}
      >
        <nav className="app-sidebar-nav" aria-label="Main navigation">
          {groups.map((group, gi) => {
            const isDragged = dragId === group.id
            const shiftY = isDragged ? dragOffsetY : (sectionShifts[group.id] ?? 0)
            const sectionStyle: CSSProperties = {
              transform: shiftY !== 0 ? `translateY(${shiftY}px)` : undefined,
            }

            return (
              <section
                key={group.id}
                ref={(el) => {
                  if (el) sectionRefs.current.set(group.id, el)
                  else sectionRefs.current.delete(group.id)
                }}
                className={`app-sidebar-section${isDragged ? ' app-sidebar-section-dragging' : ''}`}
                style={sectionStyle}
                aria-label={group.title}
              >
                <div
                  className="app-sidebar-group-head"
                  onPointerDown={(e) => onTitlePointerDown(e, group.id)}
                  onPointerMove={onTitlePointerMove}
                  onPointerUp={onTitlePointerUp}
                  onPointerCancel={onTitlePointerCancel}
                  title={expanded ? 'Drag to reorder' : undefined}
                >
                  {gi > 0 && <span className="app-sidebar-rail-mark" aria-hidden />}
                  <span className="app-sidebar-group-title app-sidebar-fade" style={staggerStyle(gi * 3)}>
                    {group.title}
                    <GripVertical size={12} className="app-sidebar-drag-hint" aria-hidden />
                  </span>
                </div>
                <ul className="app-sidebar-links">
                  {group.pages.map(({ to, label, icon: Icon }) => {
                    const linkIndex = itemIndex++
                    return (
                      <li key={to}>
                        <NavLink
                          to={to}
                          end={to === '/'}
                          title={expanded ? undefined : label}
                          aria-label={label}
                          onClick={(e) => {
                            if (to !== '/' && guardGuest(e)) return
                          }}
                          className={({ isActive }) => `nav-link ${isActive ? 'nav-link-active' : ''}`}
                        >
                          <Icon size={18} className="shrink-0" strokeWidth={1.75} />
                          <span className="app-sidebar-label app-sidebar-fade" style={staggerStyle(linkIndex + gi + 1)}>
                            {label}
                          </span>
                        </NavLink>
                      </li>
                    )
                  })}
                </ul>
              </section>
            )
          })}
        </nav>

        <div className="app-sidebar-footer">
          <button
            type="button"
            className={`app-sidebar-pin-row${pinned ? ' app-sidebar-pin-row-active' : ''}`}
            title={expanded ? undefined : pinned ? 'Unpin sidebar' : 'Pin sidebar'}
            aria-label={pinned ? 'Unpin sidebar' : 'Pin sidebar'}
            aria-pressed={pinned}
            onClick={() => setPinned((p) => !p)}
          >
            <span className="app-sidebar-pin-icon">
              {pinned ? <PinOff size={15} strokeWidth={1.75} /> : <Pin size={15} strokeWidth={1.75} />}
            </span>
            <span className="app-sidebar-label app-sidebar-fade" style={staggerStyle(itemIndex + groups.length)}>
              {pinned ? 'Unpin sidebar' : 'Keep sidebar open'}
            </span>
          </button>
        </div>
      </aside>
    </div>
  )
}
