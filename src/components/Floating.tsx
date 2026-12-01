import { useLayoutEffect, useState, type CSSProperties, type ReactNode, type RefObject } from 'react'
import { createPortal } from 'react-dom'

/**
 * Floating layers (dropdowns, popovers) render through a portal into
 * `document.body`, positioned `fixed` against their trigger.
 *
 * Why: Chromium samples a `backdrop-filter` only up to the nearest "backdrop
 * root" — any ancestor with its own backdrop-filter, filter, opacity < 1, mask,
 * clip-path or mix-blend-mode. A menu nested inside the frosted TopBar (or a
 * glass card) therefore blurs nothing but its parent's paint, and the glass
 * looks flat. Portalling lifts the layer to the page root so its blur sees the
 * real page content behind it. (React synthetic events — hover intent, key
 * handlers — still bubble through the component tree across the portal.)
 */

export type FloatingPlacement = 'bottom-start' | 'bottom-end' | 'bottom-stretch'

interface AnchoredOptions {
  placement?: FloatingPlacement
  /** gap between the trigger and the layer, px */
  offset?: number
  /** minimum distance from the viewport edges, px */
  margin?: number
  zIndex?: number
  /** cap the height to the space below the trigger (the layer must scroll its own content) */
  fit?: boolean
}

type Box = { top: number; left: number; right: number; bottom: number; width: number }

/** `position: fixed` style that tracks an anchor element across resize/scroll. */
export function useAnchoredStyle(
  anchorRef: RefObject<HTMLElement | null>,
  active: boolean,
  { placement = 'bottom-end', offset = 8, margin = 8, zIndex = 60, fit = false }: AnchoredOptions = {},
): CSSProperties {
  const [box, setBox] = useState<Box | null>(null)

  useLayoutEffect(() => {
    if (!active) {
      setBox(null)
      return
    }
    let frame = 0
    const measure = () => {
      frame = 0
      const el = anchorRef.current
      if (!el) return
      const r = el.getBoundingClientRect()
      setBox((prev) =>
        prev && prev.top === r.top && prev.left === r.left && prev.right === r.right && prev.bottom === r.bottom
          ? prev
          : { top: r.top, left: r.left, right: r.right, bottom: r.bottom, width: r.width },
      )
    }
    const schedule = () => {
      if (!frame) frame = requestAnimationFrame(measure)
    }
    measure()
    window.addEventListener('resize', schedule)
    window.addEventListener('scroll', schedule, true)
    const ro = typeof ResizeObserver !== 'undefined' ? new ResizeObserver(schedule) : null
    if (anchorRef.current) ro?.observe(anchorRef.current)
    return () => {
      if (frame) cancelAnimationFrame(frame)
      window.removeEventListener('resize', schedule)
      window.removeEventListener('scroll', schedule, true)
      ro?.disconnect()
    }
  }, [active, anchorRef])

  // First open: measure synchronously so the layer is placed (and focusable —
  // never `visibility: hidden`, which would swallow a keyboard user's focus) on
  // its very first commit; the layout effect keeps it in sync afterwards.
  let rect: Box | null = box
  if (!rect && active && anchorRef.current) {
    const r = anchorRef.current.getBoundingClientRect()
    rect = { top: r.top, left: r.left, right: r.right, bottom: r.bottom, width: r.width }
  }
  if (!rect) return { position: 'fixed', top: -9999, left: -9999, zIndex }

  const vw = document.documentElement.clientWidth
  const vh = document.documentElement.clientHeight
  const top = rect.bottom + offset
  const maxHeight = fit ? Math.max(160, vh - top - margin) : undefined

  if (placement === 'bottom-stretch') {
    return { position: 'fixed', top, left: rect.left, width: rect.width, maxHeight, zIndex, transformOrigin: 'top center' }
  }
  if (placement === 'bottom-start') {
    return { position: 'fixed', top, left: Math.max(margin, rect.left), maxHeight, zIndex, transformOrigin: 'top left' }
  }
  return { position: 'fixed', top, right: Math.max(margin, vw - rect.right), maxHeight, zIndex, transformOrigin: 'top right' }
}

/** Renders children at the end of `document.body` (outside every backdrop root). */
export function FloatingPortal({ children }: { children: ReactNode }) {
  if (typeof document === 'undefined') return null
  return createPortal(children, document.body)
}
