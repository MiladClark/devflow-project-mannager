/**
 * Shared primitives for the Data workspace (Explorer + Containers): portalled
 * popovers / menus / context menus (glass-safe, see Floating.tsx), dialogs,
 * buttons, search input, splitters and a transient "flash" toast.
 */
import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
  type ButtonHTMLAttributes,
  type CSSProperties,
  type KeyboardEvent as ReactKeyboardEvent,
  type MouseEvent as ReactMouseEvent,
  type ReactNode,
  type RefObject,
} from 'react'
import { create } from 'zustand'
import { AlertTriangle, Check, ChevronRight, Copy, Loader2, Search, X } from 'lucide-react'
import { FloatingPortal } from '../Floating'

// ================================================================ positioning

export type PopoverPlacement = 'bottom-start' | 'bottom-end' | 'top-start' | 'right-start' | 'left-start' | 'point'

export type PopoverAnchor = HTMLElement | { x: number; y: number } | null

function anchorRect(anchor: PopoverAnchor): DOMRect | null {
  if (!anchor) return null
  if (anchor instanceof HTMLElement) return anchor.getBoundingClientRect()
  return new DOMRect(anchor.x, anchor.y, 0, 0)
}

/**
 * Measures the floating panel after render and places it next to the anchor,
 * flipping / clamping so it never leaves the viewport.
 */
export function usePopoverStyle(
  anchor: PopoverAnchor,
  panelRef: RefObject<HTMLElement | null>,
  open: boolean,
  placement: PopoverPlacement,
  offset = 6,
  zIndex = 80,
): CSSProperties {
  const [pos, setPos] = useState<{ top: number; left: number; maxHeight: number } | null>(null)

  useLayoutEffect(() => {
    if (!open) {
      setPos(null)
      return
    }
    let frame = 0
    const place = () => {
      frame = 0
      const r = anchorRect(anchor)
      const panel = panelRef.current
      if (!r || !panel) return
      const vw = document.documentElement.clientWidth
      const vh = document.documentElement.clientHeight
      const m = 8
      const pw = panel.offsetWidth
      const ph = panel.scrollHeight
      let top = 0
      let left = 0
      if (placement === 'right-start' || placement === 'left-start') {
        top = r.top - 4
        left = placement === 'right-start' ? r.right + offset : r.left - pw - offset
        if (left + pw > vw - m) left = r.left - pw - offset
        if (left < m) left = r.right + offset
      } else if (placement === 'point') {
        top = r.top
        left = r.left
        if (left + pw > vw - m) left = Math.max(m, r.left - pw)
        if (top + ph > vh - m) top = Math.max(m, r.top - ph)
      } else {
        const below = placement !== 'top-start'
        top = below ? r.bottom + offset : r.top - ph - offset
        if (below && top + ph > vh - m && r.top - ph - offset > m) top = r.top - ph - offset
        if (!below && top < m) top = r.bottom + offset
        left = placement === 'bottom-end' ? r.right - pw : r.left
      }
      left = Math.min(Math.max(m, left), Math.max(m, vw - pw - m))
      top = Math.max(m, top)
      const maxHeight = Math.max(120, vh - top - m)
      setPos((prev) =>
        prev && prev.top === top && prev.left === left && prev.maxHeight === maxHeight ? prev : { top, left, maxHeight },
      )
    }
    const schedule = () => {
      if (!frame) frame = requestAnimationFrame(place)
    }
    place()
    window.addEventListener('resize', schedule)
    window.addEventListener('scroll', schedule, true)
    const ro = typeof ResizeObserver !== 'undefined' ? new ResizeObserver(schedule) : null
    if (panelRef.current) ro?.observe(panelRef.current)
    return () => {
      if (frame) cancelAnimationFrame(frame)
      window.removeEventListener('resize', schedule)
      window.removeEventListener('scroll', schedule, true)
      ro?.disconnect()
    }
  }, [open, anchor, placement, offset, panelRef])

  if (!pos) return { position: 'fixed', top: -9999, left: -9999, zIndex }
  return { position: 'fixed', top: pos.top, left: pos.left, maxHeight: pos.maxHeight, zIndex }
}

/** Closes a floating layer on outside mousedown / Escape / window blur. */
export function useDismiss(open: boolean, refs: RefObject<HTMLElement | null>[], onClose: () => void, escape = true) {
  const cb = useRef(onClose)
  cb.current = onClose
  useEffect(() => {
    if (!open) return
    const onDown = (e: MouseEvent) => {
      const t = e.target as Node
      if (refs.some((r) => r.current?.contains(t))) return
      cb.current()
    }
    const onKey = (e: KeyboardEvent) => {
      if (escape && e.key === 'Escape') {
        e.stopPropagation()
        cb.current()
      }
    }
    const onBlur = () => cb.current()
    window.addEventListener('mousedown', onDown, true)
    window.addEventListener('keydown', onKey, true)
    window.addEventListener('blur', onBlur)
    return () => {
      window.removeEventListener('mousedown', onDown, true)
      window.removeEventListener('keydown', onKey, true)
      window.removeEventListener('blur', onBlur)
    }
    // refs are stable objects
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, escape])
}

// ================================================================ popover

export function Popover({
  open,
  anchor,
  onClose,
  placement = 'bottom-start',
  children,
  className = '',
  width,
  role = 'dialog',
  ariaLabel,
  offset,
  ignoreRefs = [],
}: {
  open: boolean
  anchor: PopoverAnchor
  onClose: () => void
  placement?: PopoverPlacement
  children: ReactNode
  className?: string
  width?: number | string
  role?: string
  ariaLabel?: string
  offset?: number
  /** clicks inside these don't dismiss (e.g. the trigger button) */
  ignoreRefs?: RefObject<HTMLElement | null>[]
}) {
  const ref = useRef<HTMLDivElement>(null)
  const style = usePopoverStyle(anchor, ref, open, placement, offset)
  useDismiss(open, [ref, ...ignoreRefs], onClose)
  if (!open) return null
  return (
    <FloatingPortal>
      <div
        ref={ref}
        role={role}
        aria-label={ariaLabel}
        className={`app-frost-popover animate-pop-in overflow-y-auto rounded-xl border border-edge shadow-2xl ${className}`}
        style={{ ...style, width }}
      >
        {children}
      </div>
    </FloatingPortal>
  )
}

// ================================================================ menus

export interface MenuItemDef {
  key?: string
  label?: ReactNode
  icon?: ReactNode
  hint?: ReactNode
  onSelect?: () => void
  danger?: boolean
  disabled?: boolean
  /** tooltip, e.g. why it is disabled */
  title?: string
  checked?: boolean
  separator?: boolean
  /** non-interactive section label */
  heading?: boolean
}

function MenuList({ items, onClose, autoFocus }: { items: MenuItemDef[]; onClose: () => void; autoFocus: boolean }) {
  const listRef = useRef<HTMLDivElement>(null)

  useEffect(() => {
    if (!autoFocus) return
    const first = listRef.current?.querySelector<HTMLButtonElement>('button[role="menuitem"]:not(:disabled)')
    first?.focus({ preventScroll: true })
  }, [autoFocus])

  // closing (Escape, Tab, picking an item) hands focus back to where it was — the trigger, the
  // tree row, the grid — instead of dropping it on <body>. Layout cleanup: still attached here.
  useLayoutEffect(() => {
    const prev = document.activeElement as HTMLElement | null
    const node = listRef.current
    return () => {
      const cur = document.activeElement
      const lost = !cur || cur === document.body || (!!node && node.contains(cur))
      if (lost && prev && prev !== document.body && document.contains(prev) && typeof prev.focus === 'function') prev.focus({ preventScroll: true })
    }
  }, [])

  function onKeyDown(e: ReactKeyboardEvent) {
    const buttons = Array.from(listRef.current?.querySelectorAll<HTMLButtonElement>('button[role="menuitem"]:not(:disabled)') ?? [])
    if (!buttons.length) return
    const idx = buttons.indexOf(document.activeElement as HTMLButtonElement)
    if (e.key === 'ArrowDown') {
      e.preventDefault()
      buttons[(idx + 1) % buttons.length].focus()
    } else if (e.key === 'ArrowUp') {
      e.preventDefault()
      buttons[(idx - 1 + buttons.length) % buttons.length].focus()
    } else if (e.key === 'Home') {
      e.preventDefault()
      buttons[0].focus()
    } else if (e.key === 'End') {
      e.preventDefault()
      buttons[buttons.length - 1].focus()
    } else if (e.key === 'Tab') {
      e.preventDefault()
      onClose()
    }
  }

  return (
    <div ref={listRef} role="menu" className="flex flex-col p-1" onKeyDown={onKeyDown}>
      {items.map((it, i) => {
        if (it.separator) return <div key={it.key ?? `sep${i}`} className="app-menu-sep" role="separator" />
        if (it.heading)
          return (
            <p key={it.key ?? `h${i}`} className="px-3 pt-1.5 pb-1 text-[10px] font-semibold tracking-wider text-slate-500 uppercase">
              {it.label}
            </p>
          )
        return (
          <button
            key={it.key ?? i}
            type="button"
            role="menuitem"
            disabled={it.disabled}
            title={it.title}
            onClick={() => {
              onClose()
              it.onSelect?.()
            }}
            className={`app-menu-item !py-1.5 !text-[12.5px] ${it.danger ? 'app-menu-item-danger' : ''}`}
          >
            <span className="app-menu-item-icon">{it.checked ? <Check size={13} className="text-accent" /> : it.icon}</span>
            <span className="min-w-0 flex-1 truncate">{it.label}</span>
            {it.hint != null && <span className="ml-3 shrink-0 text-[11px] text-slate-500">{it.hint}</span>}
          </button>
        )
      })}
    </div>
  )
}

/** Dropdown menu anchored to a trigger element. */
export function Menu({
  open,
  anchor,
  onClose,
  items,
  placement = 'bottom-start',
  width = 220,
  ignoreRefs,
}: {
  open: boolean
  anchor: PopoverAnchor
  onClose: () => void
  items: MenuItemDef[]
  placement?: PopoverPlacement
  width?: number
  ignoreRefs?: RefObject<HTMLElement | null>[]
}) {
  return (
    <Popover open={open} anchor={anchor} onClose={onClose} placement={placement} width={width} role="presentation" ignoreRefs={ignoreRefs}>
      <MenuList items={items} onClose={onClose} autoFocus />
    </Popover>
  )
}

/** Button + dropdown menu in one. */
export function MenuButton({
  items,
  children,
  className = '',
  placement = 'bottom-start',
  width,
  title,
  disabled,
  ariaLabel,
}: {
  items: MenuItemDef[] | (() => MenuItemDef[])
  children: ReactNode
  className?: string
  placement?: PopoverPlacement
  width?: number
  title?: string
  disabled?: boolean
  ariaLabel?: string
}) {
  const [open, setOpen] = useState(false)
  const ref = useRef<HTMLButtonElement>(null)
  return (
    <>
      <button
        ref={ref}
        type="button"
        title={title}
        aria-label={ariaLabel}
        aria-haspopup="menu"
        aria-expanded={open}
        disabled={disabled}
        onClick={() => setOpen((o) => !o)}
        className={className}
      >
        {children}
      </button>
      <Menu
        open={open}
        anchor={ref.current}
        onClose={() => setOpen(false)}
        items={open ? (typeof items === 'function' ? items() : items) : []}
        placement={placement}
        width={width}
        ignoreRefs={[ref]}
      />
    </>
  )
}

/** Right-click menu: `const ctx = useContextMenu(); <div onContextMenu={(e) => ctx.open(e, items)} />{ctx.element}` */
export function useContextMenu() {
  const [state, setState] = useState<{ x: number; y: number; items: MenuItemDef[] } | null>(null)
  const open = useCallback((e: ReactMouseEvent | MouseEvent | { clientX: number; clientY: number; preventDefault?: () => void }, items: MenuItemDef[]) => {
    e.preventDefault?.()
    setState({ x: e.clientX, y: e.clientY, items })
  }, [])
  const close = useCallback(() => setState(null), [])
  const element = state ? (
    <Popover open anchor={{ x: state.x, y: state.y }} placement="point" onClose={close} width={268} role="presentation">
      <MenuList items={state.items} onClose={close} autoFocus />
    </Popover>
  ) : null
  return { open, close, element, isOpen: !!state }
}

/** Inline nested-menu row (opens a sub-popover to the right). */
export function SubmenuHint() {
  return <ChevronRight size={13} className="text-slate-500" />
}

// ================================================================ dialog

const DialogDepth = createContext(0)

const FOCUSABLE =
  'a[href], button:not(:disabled), input:not(:disabled):not([type="hidden"]), select:not(:disabled), textarea:not(:disabled), [contenteditable="true"], [tabindex]:not([tabindex="-1"])'

export function Dialog({
  open,
  onClose,
  title,
  icon,
  description,
  children,
  footer,
  width = 520,
  tone = 'default',
  busy = false,
  initialFocus,
}: {
  open: boolean
  onClose: () => void
  title: ReactNode
  icon?: ReactNode
  description?: ReactNode
  children?: ReactNode
  footer?: ReactNode
  width?: number
  tone?: 'default' | 'danger' | 'warning'
  /** blocks Escape / outside close while an action runs */
  busy?: boolean
  initialFocus?: RefObject<HTMLElement | null>
}) {
  const depth = useContext(DialogDepth)
  const panelRef = useRef<HTMLDivElement>(null)
  const titleId = useId()
  const restoreRef = useRef<Element | null>(null)

  useEffect(() => {
    if (!open) return
    restoreRef.current = document.activeElement
    const t = setTimeout(() => {
      const target =
        initialFocus?.current ??
        panelRef.current?.querySelector<HTMLElement>('[data-autofocus]') ??
        panelRef.current?.querySelector<HTMLElement>('input:not([type="hidden"]):not(:disabled), textarea, select') ??
        panelRef.current
      target?.focus()
    }, 30)
    return () => {
      clearTimeout(t)
      const el = restoreRef.current as HTMLElement | null
      if (el && typeof el.focus === 'function' && document.contains(el)) el.focus({ preventScroll: true })
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open])

  useEffect(() => {
    if (!open) return
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Escape' && e.key !== 'Tab') return
      // handled inside (editor autocomplete, a menu, a search box clearing itself)
      if (e.defaultPrevented) return
      // the global confirm dialog sits above us — it handles its own keys
      if (document.querySelector('[role="alertdialog"]')) return
      // only the top-most data dialog reacts
      const panel = panelRef.current
      const dialogs = document.querySelectorAll('[data-data-dialog]')
      if (!panel || dialogs[dialogs.length - 1] !== panel) return
      if (e.key === 'Tab') {
        // focus trap: Tab / Shift+Tab cycle inside the dialog
        const items = Array.from(panel.querySelectorAll<HTMLElement>(FOCUSABLE)).filter((el) => el.getClientRects().length > 0)
        if (!items.length) {
          e.preventDefault()
          panel.focus()
          return
        }
        const first = items[0]
        const last = items[items.length - 1]
        const cur = document.activeElement
        if (!cur || !panel.contains(cur)) {
          e.preventDefault()
          ;(e.shiftKey ? last : first).focus()
        } else if (e.shiftKey && (cur === first || cur === panel)) {
          e.preventDefault()
          last.focus()
        } else if (!e.shiftKey && cur === last) {
          e.preventDefault()
          first.focus()
        }
        return
      }
      if (busy) return
      e.preventDefault()
      e.stopPropagation()
      onClose()
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [open, busy, onClose])

  if (!open) return null
  const ring = tone === 'danger' ? 'border-rose-500/30' : tone === 'warning' ? 'border-amber-500/30' : 'border-edge'
  return (
    <FloatingPortal>
      <div className="fixed inset-0 flex items-center justify-center p-4" style={{ zIndex: 90 + depth * 2 }} role="presentation">
        <div className="app-scrim absolute inset-0" onMouseDown={() => !busy && onClose()} aria-hidden />
        <div
          ref={panelRef}
          data-data-dialog
          role="dialog"
          aria-modal="true"
          aria-labelledby={titleId}
          tabIndex={-1}
          className={`app-frost-popover relative flex max-h-[min(88vh,52rem)] w-full animate-scale-in flex-col rounded-2xl border shadow-2xl outline-none ${ring}`}
          style={{ maxWidth: width }}
        >
          <div className="flex items-start gap-3 px-5 pt-5 pb-3">
            {icon && <div className="mt-0.5 flex h-9 w-9 shrink-0 items-center justify-center rounded-lg bg-panel2">{icon}</div>}
            <div className="min-w-0 flex-1">
              <h3 id={titleId} className="text-base font-semibold text-white">
                {title}
              </h3>
              {description && <div className="mt-1 text-sm leading-relaxed text-slate-400">{description}</div>}
            </div>
            <button
              type="button"
              onClick={onClose}
              disabled={busy}
              className="shrink-0 rounded-md p-1 text-slate-500 hover:bg-panel2 hover:text-slate-300 disabled:opacity-40"
              aria-label="Close"
            >
              <X size={16} />
            </button>
          </div>
          <DialogDepth.Provider value={depth + 1}>
            {children != null && <div className="min-h-0 flex-1 overflow-y-auto px-5 pb-4">{children}</div>}
          </DialogDepth.Provider>
          {footer && <div className="flex flex-wrap items-center justify-end gap-2 border-t border-edge px-5 py-3.5">{footer}</div>}
        </div>
      </div>
    </FloatingPortal>
  )
}

/** Destructive action gated behind typing the object's name. */
export function TypedConfirmDialog({
  open,
  onClose,
  onConfirm,
  title,
  message,
  expected,
  confirmLabel = 'Delete',
  busy,
  error,
}: {
  open: boolean
  onClose: () => void
  onConfirm: () => void
  title: string
  message: ReactNode
  expected: string
  confirmLabel?: string
  busy?: boolean
  error?: string | null
}) {
  const [text, setText] = useState('')
  useEffect(() => {
    if (open) setText('')
  }, [open])
  const ok = text === expected
  return (
    <Dialog
      open={open}
      onClose={onClose}
      tone="danger"
      busy={busy}
      title={title}
      width={460}
      icon={<AlertTriangle size={17} className="text-rose-400" />}
      description={message}
      footer={
        <>
          <Btn variant="secondary" onClick={onClose} disabled={busy}>
            Cancel
          </Btn>
          <Btn variant="danger" onClick={onConfirm} disabled={!ok || busy} busy={busy}>
            {confirmLabel}
          </Btn>
        </>
      }
    >
      <label className="block text-xs text-slate-400">
        Type <span className="rounded bg-panel2 px-1.5 py-0.5 font-mono text-[12px] text-white select-text">{expected}</span> to confirm
        <input
          value={text}
          onChange={(e) => setText(e.target.value)}
          onKeyDown={(e) => e.key === 'Enter' && ok && !busy && onConfirm()}
          spellCheck={false}
          autoComplete="off"
          className="net-input mt-2 w-full font-mono"
          aria-label={`Type ${expected} to confirm`}
        />
      </label>
      {error && <p className="mt-3 rounded-lg border border-rose-500/30 bg-rose-500/10 px-3 py-2 text-xs text-rose-300 select-text">{error}</p>}
    </Dialog>
  )
}

// ================================================================ buttons & inputs

type BtnVariant = 'primary' | 'secondary' | 'ghost' | 'danger' | 'danger-soft' | 'success-soft'

const BTN: Record<BtnVariant, string> = {
  primary: 'bg-accent text-accent-fg hover:bg-cyan-300 font-semibold',
  secondary: 'border border-edge text-slate-300 hover:border-accent/50 hover:text-white bg-transparent',
  ghost: 'text-slate-400 hover:bg-panel2 hover:text-slate-200',
  danger: 'bg-rose-600 text-[#fff] hover:bg-rose-700 font-semibold',
  'danger-soft': 'bg-rose-500/10 text-rose-400 hover:bg-rose-500/20',
  'success-soft': 'bg-emerald-500/10 text-emerald-400 hover:bg-emerald-500/20',
}

export function Btn({
  variant = 'secondary',
  size = 'md',
  busy,
  icon,
  className = '',
  children,
  type = 'button',
  ...rest
}: ButtonHTMLAttributes<HTMLButtonElement> & {
  variant?: BtnVariant
  size?: 'xs' | 'sm' | 'md'
  busy?: boolean
  icon?: ReactNode
}) {
  const sz = size === 'xs' ? 'h-7 px-2 text-[11.5px] gap-1 rounded-md' : size === 'sm' ? 'h-8 px-2.5 text-xs gap-1.5 rounded-lg' : 'h-9 px-3.5 text-sm gap-2 rounded-lg'
  return (
    <button
      type={type}
      {...rest}
      className={`press inline-flex shrink-0 items-center justify-center font-medium whitespace-nowrap transition-colors disabled:cursor-not-allowed disabled:opacity-45 ${sz} ${BTN[variant]} ${className}`}
    >
      {busy ? <Loader2 size={size === 'md' ? 15 : 13} className="animate-spin" /> : icon}
      {children}
    </button>
  )
}

export function IconBtn({
  label,
  children,
  className = '',
  active,
  tone,
  size = 'md',
  type = 'button',
  ...rest
}: ButtonHTMLAttributes<HTMLButtonElement> & { label: string; active?: boolean; tone?: 'danger'; size?: 'sm' | 'md' }) {
  const sz = size === 'sm' ? 'h-7 w-7' : 'h-8 w-8'
  return (
    <button
      type={type}
      title={label}
      aria-label={label}
      {...rest}
      className={`press inline-flex shrink-0 items-center justify-center rounded-lg transition-colors disabled:cursor-not-allowed disabled:opacity-40 ${sz} ${
        active
          ? 'bg-accent/15 text-accent'
          : tone === 'danger'
            ? 'text-slate-500 hover:bg-rose-500/10 hover:text-rose-400'
            : 'text-slate-400 hover:bg-panel2 hover:text-slate-100'
      } ${className}`}
    >
      {children}
    </button>
  )
}

export function SearchInput({
  value,
  onChange,
  placeholder = 'Search…',
  className = '',
  inputRef,
  onKeyDown,
  autoFocus,
  ariaLabel,
  size = 'md',
}: {
  value: string
  onChange: (v: string) => void
  placeholder?: string
  className?: string
  inputRef?: RefObject<HTMLInputElement | null>
  onKeyDown?: (e: ReactKeyboardEvent<HTMLInputElement>) => void
  autoFocus?: boolean
  ariaLabel?: string
  size?: 'sm' | 'md'
}) {
  return (
    <div className={`relative flex items-center ${className}`}>
      <Search size={size === 'sm' ? 13 : 14} className="pointer-events-none absolute left-2.5 text-slate-500" />
      <input
        ref={inputRef}
        value={value}
        autoFocus={autoFocus}
        onChange={(e) => onChange(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === 'Escape' && value) {
            e.preventDefault()
            e.stopPropagation()
            onChange('')
          }
          onKeyDown?.(e)
        }}
        placeholder={placeholder}
        aria-label={ariaLabel ?? placeholder}
        spellCheck={false}
        className={`net-input w-full !pr-7 ${size === 'sm' ? '!h-8 !py-1 !pl-7.5 !text-xs' : '!h-9 !py-1.5 !pl-8'}`}
      />
      {value && (
        <button
          type="button"
          onClick={() => onChange('')}
          className="absolute right-1.5 rounded p-0.5 text-slate-500 hover:text-slate-200"
          aria-label="Clear search"
        >
          <X size={13} />
        </button>
      )}
    </div>
  )
}

export function Kbd({ children }: { children: ReactNode }) {
  return <kbd className="app-menu-kbd">{children}</kbd>
}

export function CopyButton({ text, label = 'Copy', size = 13, className = '' }: { text: string | (() => string); label?: string; size?: number; className?: string }) {
  const [done, setDone] = useState(false)
  return (
    <button
      type="button"
      title={label}
      aria-label={label}
      onClick={(e) => {
        e.stopPropagation()
        void copyText(typeof text === 'function' ? text() : text)
        setDone(true)
        setTimeout(() => setDone(false), 1200)
      }}
      className={`press inline-flex shrink-0 items-center justify-center rounded-md p-1 text-slate-500 transition-colors hover:bg-panel2 hover:text-slate-200 ${className}`}
    >
      {done ? <Check size={size} className="text-emerald-400" /> : <Copy size={size} />}
    </button>
  )
}

/** Status / info chip using the shared `.net-chip` look. */
export function Chip({
  children,
  tone = 'neutral',
  className = '',
  title,
}: {
  children: ReactNode
  tone?: 'neutral' | 'accent' | 'emerald' | 'amber' | 'rose' | 'sky' | 'violet'
  className?: string
  title?: string
}) {
  const t =
    tone === 'accent'
      ? 'border-accent/30 bg-accent/10 text-accent'
      : tone === 'emerald'
        ? 'border-emerald-500/30 bg-emerald-500/10 text-emerald-400'
        : tone === 'amber'
          ? 'border-amber-500/30 bg-amber-500/10 text-amber-400'
          : tone === 'rose'
            ? 'border-rose-500/30 bg-rose-500/10 text-rose-400'
            : tone === 'sky'
              ? 'border-sky-500/30 bg-sky-500/10 text-sky-400'
              : tone === 'violet'
                ? 'border-violet-500/30 bg-violet-500/10 text-violet-300'
                : 'border-edge bg-panel2 text-slate-400'
  return (
    <span className={`net-chip ${t} ${className}`} title={title}>
      {children}
    </span>
  )
}

/** Error box with selectable, monospace detail. */
export function ErrorBox({ title, detail, action, className = '' }: { title: string; detail?: string | null; action?: ReactNode; className?: string }) {
  return (
    <div className={`rounded-xl border border-rose-500/30 bg-rose-500/5 px-4 py-3 ${className}`} role="alert">
      <p className="text-sm font-medium text-rose-400">{title}</p>
      {detail && <p className="mt-1 font-mono text-xs leading-relaxed break-words whitespace-pre-wrap text-slate-400 select-text">{detail}</p>}
      {action && <div className="mt-2.5">{action}</div>}
    </div>
  )
}

// ================================================================ clipboard + flash

interface FlashState {
  items: { id: number; text: string; tone: 'ok' | 'err' }[]
  push: (text: string, tone?: 'ok' | 'err') => void
}
let flashSeq = 0
export const useFlash = create<FlashState>((set) => ({
  items: [],
  push: (text, tone = 'ok') => {
    const id = ++flashSeq
    set((s) => ({ items: [...s.items.slice(-2), { id, text, tone }] }))
    setTimeout(() => set((s) => ({ items: s.items.filter((i) => i.id !== id) })), 1800)
  },
}))

/** Transient, non-persisted feedback ("Copied 12 rows") — never lands in the bell. */
export function flash(text: string, tone: 'ok' | 'err' = 'ok') {
  useFlash.getState().push(text, tone)
}

export function FlashHost() {
  const items = useFlash((s) => s.items)
  if (!items.length) return null
  return (
    <FloatingPortal>
      <div className="pointer-events-none fixed bottom-6 left-1/2 z-[120] flex -translate-x-1/2 flex-col items-center gap-2" aria-live="polite">
        {items.map((i) => (
          <div
            key={i.id}
            className={`app-frost-popover animate-pop-in flex items-center gap-2 rounded-full border px-3.5 py-1.5 text-xs font-medium shadow-xl ${
              i.tone === 'err' ? 'border-rose-500/40 text-rose-300' : 'border-edge text-slate-200'
            }`}
          >
            {i.tone === 'err' ? <X size={13} className="text-rose-400" /> : <Check size={13} className="text-emerald-400" />}
            {i.text}
          </div>
        ))}
      </div>
    </FloatingPortal>
  )
}

export async function copyText(text: string, message?: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text)
    if (message) flash(message)
    return true
  } catch {
    // clipboard API can be blocked — fall back to a hidden textarea
    try {
      const ta = document.createElement('textarea')
      ta.value = text
      ta.style.position = 'fixed'
      ta.style.opacity = '0'
      document.body.appendChild(ta)
      ta.select()
      document.execCommand('copy')
      ta.remove()
      if (message) flash(message)
      return true
    } catch {
      flash('Copy failed', 'err')
      return false
    }
  }
}

// ================================================================ splitters

/**
 * Persisted drag-resize for split panes. Returns the current size and a
 * pointer-down handler for the divider (+ keyboard support via onKeyDown).
 */
export function useSplitter({
  storageKey,
  initial,
  min,
  max,
  axis = 'x',
  invert = false,
}: {
  storageKey: string
  initial: number
  min: number
  max: number | (() => number)
  axis?: 'x' | 'y'
  /** dragging towards the start grows the pane (pane sits after the divider) */
  invert?: boolean
}) {
  const clampMax = () => (typeof max === 'function' ? max() : max)
  const [size, setSize] = useState<number>(() => {
    try {
      const v = Number(localStorage.getItem(storageKey))
      return Number.isFinite(v) && v > 0 ? Math.min(Math.max(v, min), clampMax()) : initial
    } catch {
      return initial
    }
  })
  const [dragging, setDragging] = useState(false)
  const sizeRef = useRef(size)
  sizeRef.current = size

  const persist = useCallback(
    (v: number) => {
      try {
        localStorage.setItem(storageKey, String(Math.round(v)))
      } catch {
        /* ignore */
      }
    },
    [storageKey],
  )

  const onPointerDown = useCallback(
    (e: React.PointerEvent<HTMLElement>) => {
      if (e.button !== 0) return
      e.preventDefault()
      const start = axis === 'x' ? e.clientX : e.clientY
      const startSize = sizeRef.current
      const el = e.currentTarget
      el.setPointerCapture(e.pointerId)
      setDragging(true)
      const move = (ev: PointerEvent) => {
        const delta = (axis === 'x' ? ev.clientX : ev.clientY) - start
        const next = Math.min(Math.max(startSize + (invert ? -delta : delta), min), clampMax())
        setSize(next)
      }
      const up = () => {
        setDragging(false)
        persist(sizeRef.current)
        el.removeEventListener('pointermove', move)
        el.removeEventListener('pointerup', up)
        el.removeEventListener('pointercancel', up)
      }
      el.addEventListener('pointermove', move)
      el.addEventListener('pointerup', up)
      el.addEventListener('pointercancel', up)
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [axis, invert, min, persist],
  )

  const onKeyDown = useCallback(
    (e: ReactKeyboardEvent) => {
      const dec = axis === 'x' ? 'ArrowLeft' : 'ArrowUp'
      const inc = axis === 'x' ? 'ArrowRight' : 'ArrowDown'
      if (e.key !== dec && e.key !== inc) return
      e.preventDefault()
      const step = e.shiftKey ? 48 : 16
      const dir = (e.key === inc ? 1 : -1) * (invert ? -1 : 1)
      const next = Math.min(Math.max(sizeRef.current + dir * step, min), clampMax())
      setSize(next)
      persist(next)
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [axis, invert, min, persist],
  )

  return { size, dragging, onPointerDown, onKeyDown, setSize }
}

export function SplitHandle({
  axis = 'x',
  onPointerDown,
  onKeyDown,
  dragging,
  label = 'Resize',
  value,
}: {
  axis?: 'x' | 'y'
  onPointerDown: (e: React.PointerEvent<HTMLElement>) => void
  onKeyDown?: (e: ReactKeyboardEvent) => void
  dragging?: boolean
  label?: string
  value?: number
}) {
  return (
    <div
      role="separator"
      aria-orientation={axis === 'x' ? 'vertical' : 'horizontal'}
      aria-label={label}
      aria-valuenow={value}
      tabIndex={0}
      onPointerDown={onPointerDown}
      onKeyDown={onKeyDown}
      className={`group relative z-10 shrink-0 outline-none ${axis === 'x' ? 'w-px cursor-col-resize' : 'h-px cursor-row-resize'} bg-edge`}
    >
      <span
        className={`absolute transition-colors ${
          axis === 'x' ? '-inset-x-1.5 inset-y-0' : '-inset-y-1.5 inset-x-0'
        } ${dragging ? 'bg-accent/40' : 'group-hover:bg-accent/25 group-focus-visible:bg-accent/40'}`}
      />
    </div>
  )
}

// ================================================================ misc

/** Debounced value. */
export function useDebounced<T>(value: T, ms: number): T {
  const [v, setV] = useState(value)
  useEffect(() => {
    const t = setTimeout(() => setV(value), ms)
    return () => clearTimeout(t)
  }, [value, ms])
  return v
}

/** True while the document is visible (polling pauses in the background). */
export function usePageVisible(): boolean {
  const [visible, setVisible] = useState(() => typeof document === 'undefined' || document.visibilityState !== 'hidden')
  useEffect(() => {
    const on = () => setVisible(document.visibilityState !== 'hidden')
    document.addEventListener('visibilitychange', on)
    return () => document.removeEventListener('visibilitychange', on)
  }, [])
  return visible
}

/** Uppercase section label used across the workspace. */
export function SectionLabel({ children, className = '' }: { children: ReactNode; className?: string }) {
  return <h3 className={`text-[11px] font-semibold tracking-wider text-slate-500 uppercase ${className}`}>{children}</h3>
}

/** Thin horizontal usage bar (0–1). */
export function UsageBar({ value, tone = 'accent', className = '' }: { value: number; tone?: 'accent' | 'amber' | 'rose' | 'emerald'; className?: string }) {
  const v = Math.max(0, Math.min(1, Number.isFinite(value) ? value : 0))
  const color =
    tone === 'amber' ? 'bg-amber-400' : tone === 'rose' ? 'bg-rose-400' : tone === 'emerald' ? 'bg-emerald-400' : 'bg-accent'
  return (
    <span className={`relative block h-1.5 overflow-hidden rounded-full bg-slate-500/15 ${className}`}>
      <span className={`absolute inset-y-0 left-0 rounded-full ${color}`} style={{ width: `${(v * 100).toFixed(2)}%` }} />
    </span>
  )
}
