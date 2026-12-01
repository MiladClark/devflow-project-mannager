import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type FocusEvent as ReactFocusEvent,
  type KeyboardEvent as ReactKeyboardEvent,
  type MouseEvent as ReactMouseEvent,
  type PointerEvent as ReactPointerEvent,
} from 'react'
import { Link, useLocation } from 'react-router-dom'
import { ChevronRight, GripVertical, Pin, PinOff, Server } from 'lucide-react'
import { useGuestLock } from '../lib/guest'
import { getOpenNavItems, getSidebarPinned, setOpenNavItems, setSidebarPinned } from '../lib/sidebar'
import { navActive, navItemId, navMatches, type NavGroup, type NavPage } from '../lib/nav'
import { useRemote, useRemoteLive } from '../state/remote'
import {
  computeDropIndexFromLayout,
  computeSectionShifts,
  measureSectionLayout,
  reorderByDropIndex,
  type SectionLayout,
} from '../lib/sidebar-drag'
import { getOrderedNavGroups, setNavGroupOrder } from '../lib/sidebar-nav-order'
import { FloatingPortal } from './Floating'

/** Hover intent — a pointer just passing across the rail must not pop it open. */
const SIDEBAR_OPEN_DELAY_MS = 120
const SIDEBAR_CLOSE_DELAY_MS = 250
const DRAG_THRESHOLD_PX = 8
/** hover intent before a collapsed parent peeks its children in a flyout */
const FLYOUT_OPEN_DELAY_MS = 320
const FLYOUT_CLOSE_DELAY_MS = 180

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
 * Items may nest one level (e.g. Data ▸ Containers ▸ Images/Volumes/…).
 */
export function Sidebar() {
  const { guardGuest } = useGuestLock()
  const location = useLocation()
  const [pinned, setPinned] = useState(getSidebarPinned)
  const [hoverOpen, setHoverOpen] = useState(false)
  const [groups, setGroups] = useState(getOrderedNavGroups)
  // Servers lists every saved SSH host (with a live status dot) as a sub-item
  useRemoteLive()
  const remoteHosts = useRemote((s) => s.hosts)
  const remoteStatus = useRemote((s) => s.status)
  const shownGroups: NavGroup[] = useMemo(
    () =>
      groups.map((g) => ({
        ...g,
        pages: g.pages.map((p) =>
          p.dynamic === 'servers'
            ? {
                ...p,
                children: remoteHosts.map(
                  (h): NavPage => ({
                    label: h.name,
                    to: `/servers/${encodeURIComponent(h.id)}`,
                    icon: Server,
                    status: (() => {
                      const st = remoteStatus[h.id]?.state
                      return st === 'connected' ? 'ok' : st === 'connecting' ? 'busy' : st === 'error' ? 'error' : 'off'
                    })(),
                    badge: h.environment === 'production' ? { text: 'prod', tone: 'rose' } : h.environment === 'staging' ? { text: 'stage', tone: 'amber' } : undefined,
                  }),
                ),
              }
            : p,
        ),
      })),
    [groups, remoteHosts, remoteStatus],
  )
  const [dragId, setDragId] = useState<string | null>(null)
  const [dragOffsetY, setDragOffsetY] = useState(0)
  const [sectionShifts, setSectionShifts] = useState<Record<string, number>>({})
  const [openItems, setOpenItems] = useState<string[]>(getOpenNavItems)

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

  const setItemOpen = useCallback((id: string, open: boolean) => {
    setOpenItems((cur) => {
      if (cur.includes(id) === open) return cur
      const next = open ? [...cur, id] : cur.filter((x) => x !== id)
      setOpenNavItems(next)
      return next
    })
  }, [])

  // landing on a child route (deep link, palette, shortcut) reveals its parent's sub-list —
  // once per location: a later host/status refresh must not re-open a list the user collapsed
  const revealedFor = useRef<string | null>(null)
  useEffect(() => {
    const at = location.pathname + location.search
    if (revealedFor.current === at) return
    for (const g of shownGroups) {
      for (const p of g.pages) {
        if (p.children && navActive(p, location.pathname, location.search) === 'child') {
          setItemOpen(navItemId(p), true)
          revealedFor.current = at
          return
        }
      }
    }
    // not on a child route (or dynamic children — servers — not loaded yet): retry when they arrive
    revealedFor.current = null
  }, [location.pathname, location.search, shownGroups, setItemOpen])

  // Arrow-key roving between the visible links (Tab order is unchanged)
  function onNavKeyDown(e: ReactKeyboardEvent<HTMLElement>) {
    if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp' && e.key !== 'Home' && e.key !== 'End') return
    const links = Array.from(e.currentTarget.querySelectorAll<HTMLElement>('[data-nav-link]')).filter((el) => !el.closest('[inert]'))
    const i = links.indexOf(document.activeElement as HTMLElement)
    if (i === -1) return
    e.preventDefault()
    const next =
      e.key === 'Home' ? 0 : e.key === 'End' ? links.length - 1 : (i + (e.key === 'ArrowDown' ? 1 : -1) + links.length) % links.length
    links[next]?.focus()
  }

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
        <nav className="app-sidebar-nav" aria-label="Main navigation" onKeyDown={onNavKeyDown}>
          {shownGroups.map((group, gi) => {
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
                  {group.pages.map((page) => {
                    const linkIndex = itemIndex++
                    const childStart = itemIndex
                    if (page.children?.length) itemIndex += page.children.length
                    return (
                      <SidebarItem
                        key={page.to}
                        page={page}
                        expanded={expanded}
                        stagger={linkIndex + gi + 1}
                        childStagger={childStart + gi + 1}
                        open={openItems.includes(navItemId(page))}
                        onOpenChange={(o) => setItemOpen(navItemId(page), o)}
                        pathname={location.pathname}
                        search={location.search}
                        guard={(e) => page.to !== '/' && guardGuest(e)}
                      />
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

function SidebarLink({
  page,
  active,
  parentActive,
  expanded,
  stagger,
  sub,
  onKeyDown,
  guard,
  className = '',
}: {
  page: NavPage
  active: boolean
  parentActive?: boolean
  expanded: boolean
  stagger: number
  sub?: boolean
  onKeyDown?: (e: ReactKeyboardEvent<HTMLAnchorElement>) => void
  guard: (e: ReactMouseEvent) => boolean
  className?: string
}) {
  const Icon = page.icon
  return (
    <Link
      to={page.to}
      data-nav-link
      title={expanded ? undefined : page.label}
      aria-label={page.label}
      aria-current={active ? 'page' : undefined}
      onClick={(e) => {
        guard(e)
      }}
      onKeyDown={onKeyDown}
      className={`nav-link${sub ? ' nav-sublink' : ''}${active ? ' nav-link-active' : ''}${parentActive ? ' nav-link-parent-active' : ''} ${className}`}
    >
      <span className="relative flex shrink-0">
        <Icon size={sub ? 15 : 18} className="shrink-0" strokeWidth={1.75} />
        {page.status && <span className={`app-sidebar-status app-sidebar-status-${page.status}`} aria-label={page.status === 'ok' ? 'connected' : page.status === 'busy' ? 'connecting' : page.status === 'error' ? 'connection failed' : 'disconnected'} />}
      </span>
      <span className="app-sidebar-label app-sidebar-fade flex min-w-0 items-center gap-1.5" style={staggerStyle(stagger)}>
        <span className="truncate">{page.label}</span>
        {page.badge && <span className={`app-sidebar-badge app-sidebar-badge-${page.badge.tone}`}>{page.badge.text}</span>}
      </span>
    </Link>
  )
}

/**
 * One sidebar entry. Items with `children` get a disclosure chevron, an
 * animated sub-list (persisted open state), active-state propagation to the
 * parent and — while collapsed — a hover flyout that peeks the children.
 * Sub-items keep the parent's icon column, so the rail geometry never shifts
 * between the collapsed and expanded sidebar.
 */
function SidebarItem({
  page,
  expanded,
  stagger,
  childStagger,
  open,
  onOpenChange,
  pathname,
  search,
  guard,
}: {
  page: NavPage
  expanded: boolean
  stagger: number
  childStagger: number
  open: boolean
  onOpenChange: (open: boolean) => void
  pathname: string
  search: string
  guard: (e: ReactMouseEvent) => boolean
}) {
  const rowRef = useRef<HTMLDivElement>(null)
  const subRef = useRef<HTMLUListElement>(null)
  const [flyout, setFlyout] = useState<DOMRect | null>(null)
  const flyTimer = useRef<ReturnType<typeof setTimeout> | null>(null)
  const children = page.children ?? []
  const state = navActive(page, pathname, search)
  const subId = `sb-sub-${navItemId(page).replace(/[^a-z0-9]/gi, '')}`

  const clearFly = () => {
    if (flyTimer.current) clearTimeout(flyTimer.current)
    flyTimer.current = null
  }
  useEffect(() => clearFly, [])
  // never leave a flyout behind when the item opens inline or the rail closes
  useEffect(() => {
    if (open || !expanded) {
      clearFly()
      setFlyout(null)
    }
  }, [open, expanded])
  // navigating away closes it too
  useEffect(() => setFlyout(null), [pathname, search])

  if (!children.length) {
    return (
      <li>
        <SidebarLink page={page} active={state === 'self'} expanded={expanded} stagger={stagger} guard={guard} />
      </li>
    )
  }

  const hoverIn = () => {
    if (open) return
    clearFly()
    flyTimer.current = setTimeout(() => {
      const r = rowRef.current?.getBoundingClientRect()
      if (r) setFlyout(r)
    }, FLYOUT_OPEN_DELAY_MS)
  }
  const hoverOut = () => {
    clearFly()
    flyTimer.current = setTimeout(() => setFlyout(null), FLYOUT_CLOSE_DELAY_MS)
  }

  function onParentKey(e: ReactKeyboardEvent<HTMLAnchorElement>) {
    if (e.key === 'ArrowRight') {
      e.preventDefault()
      if (!open) onOpenChange(true)
      else subRef.current?.querySelector<HTMLElement>('[data-nav-link]')?.focus()
    } else if (e.key === 'ArrowLeft' && open) {
      e.preventDefault()
      onOpenChange(false)
    }
  }
  function onChildKey(e: ReactKeyboardEvent<HTMLAnchorElement>) {
    if (e.key === 'ArrowLeft') {
      e.preventDefault()
      rowRef.current?.querySelector<HTMLElement>('[data-nav-link]')?.focus()
    }
  }

  // collapsed parent with the current page inside → the parent carries the active pill
  const parentSelf = state === 'self' || (state === 'child' && !open)
  const entries: NavPage[] = [{ ...page, children: undefined }, ...children]

  return (
    <li className="app-sidebar-item-parent">
      <div ref={rowRef} className="app-sidebar-parent-row" onMouseEnter={hoverIn} onMouseLeave={hoverOut}>
        <SidebarLink
          page={page}
          active={parentSelf}
          parentActive={state === 'child' && open}
          expanded={expanded}
          stagger={stagger}
          guard={guard}
          onKeyDown={onParentKey}
        />
        <span className={`app-sidebar-caret${open ? ' app-sidebar-caret-open' : ''}`} aria-hidden />
        <button
          type="button"
          tabIndex={expanded ? 0 : -1}
          aria-expanded={open}
          aria-controls={subId}
          aria-label={`${open ? 'Hide' : 'Show'} ${page.label} sections`}
          title={open ? 'Collapse' : 'Expand'}
          onClick={() => {
            clearFly()
            setFlyout(null)
            onOpenChange(!open)
          }}
          className="app-sidebar-disclosure app-sidebar-fade"
          style={staggerStyle(stagger)}
        >
          <ChevronRight size={14} strokeWidth={2} className={`transition-transform duration-200 ${open ? 'rotate-90' : ''}`} />
        </button>
      </div>
      <div className={`app-sidebar-sub${open ? ' app-sidebar-sub-open' : ''}`} inert={!open}>
        <ul ref={subRef} id={subId} className="app-sidebar-sublinks" aria-label={`${page.label} sections`}>
          {children.map((c, i) => (
            <li key={c.to}>
              <SidebarLink
                page={c}
                sub
                active={navMatches(c.to, pathname, search)}
                expanded={expanded}
                stagger={childStagger + i}
                guard={guard}
                onKeyDown={onChildKey}
              />
            </li>
          ))}
        </ul>
      </div>

      {flyout && !open && expanded && (
        <FloatingPortal>
          <div
            role="menu"
            aria-label={`${page.label} sections`}
            className="app-frost-popover animate-pop-in fixed w-52 rounded-xl border border-edge p-1.5 shadow-2xl"
            style={{
              // keep the whole flyout on screen (header + entries + footer ≈ 32px rows)
              top: Math.max(8, Math.min(flyout.top - 6, window.innerHeight - 8 - (78 + entries.length * 32))),
              left: flyout.right + 10,
              zIndex: 70,
            }}
            onMouseEnter={clearFly}
            onMouseLeave={hoverOut}
          >
            <p className="px-2.5 pt-1 pb-1.5 text-[10px] font-semibold tracking-wider text-slate-500 uppercase">{page.label}</p>
            {entries.map((c, i) => {
              const Icon = c.icon
              const active = i === 0 ? state === 'self' : navMatches(c.to, pathname, search)
              return (
                <Link
                  key={c.to}
                  to={c.to}
                  role="menuitem"
                  aria-current={active ? 'page' : undefined}
                  onClick={(e) => {
                    if (!guard(e)) setFlyout(null)
                  }}
                  className={`app-menu-item !py-1.5 !text-[13px] ${active ? '!text-accent' : ''}`}
                >
                  <span className={`app-menu-item-icon ${active ? '!text-accent' : ''}`}>
                    <Icon size={14} strokeWidth={1.85} />
                  </span>
                  {i === 0 ? `All ${page.label.toLowerCase()}` : c.label}
                </Link>
              )
            })}
            <div className="app-menu-sep" />
            <button
              type="button"
              onClick={() => {
                setFlyout(null)
                onOpenChange(true)
              }}
              className="app-menu-item !py-1 !text-[11.5px] !text-slate-500"
            >
              <span className="app-menu-item-icon">
                <ChevronRight size={12} className="rotate-90" />
              </span>
              Keep expanded in sidebar
            </button>
          </div>
        </FloatingPortal>
      )}
    </li>
  )
}
