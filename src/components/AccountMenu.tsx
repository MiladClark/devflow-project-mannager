import { useCallback, useEffect, useId, useRef, useState, type KeyboardEvent as ReactKeyboardEvent, type ReactNode } from 'react'
import { useLocation, useNavigate } from 'react-router-dom'
import {
  AlertTriangle,
  Bell,
  CheckCircle2,
  ChevronRight,
  ExternalLink,
  Globe,
  KeyRound,
  Keyboard,
  Loader2,
  LogIn,
  LogOut,
  Minimize2,
  Monitor,
  Moon,
  Network,
  Power,
  RefreshCw,
  Settings as SettingsIcon,
  Sun,
  User,
} from 'lucide-react'
import { api, isElectron } from '../lib/ipc'
import { useGuestLock } from '../lib/guest'
import { isGuestLicense } from '../lib/entitlements'
import { THEMES, setThemeChoice, useThemeChoice, type ThemeMode } from '../lib/theme'
import { accountInitials, accountVisual, TONE_BADGE, TONE_DOT, useLicenseState } from '../lib/account'
import { openShortcutHelp } from '../lib/app-events'
import { useApp } from '../state/store'
import { notify } from '../state/notifications'
import { confirmAction } from '../state/confirm'
import { APP_VERSION } from '../version'
import { FloatingPortal, useAnchoredStyle } from './Floating'
import type { AppSettings, LicenseState, UpdateCheckResult } from '../shared/types'

/** Hover intent before opening, grace period before closing, exit animation length. */
const OPEN_DELAY_MS = 140
const CLOSE_DELAY_MS = 220
const EXIT_MS = 130

type OpenMode = 'hover' | 'sticky'
type UpdateState = { phase: 'idle' } | { phase: 'checking' } | { phase: 'done'; res: UpdateCheckResult }

const MODE_OPTIONS: { id: ThemeMode; label: string; icon: typeof Sun }[] = [
  { id: 'light', label: 'Light', icon: Sun },
  { id: 'dark', label: 'Dark', icon: Moon },
  { id: 'system', label: 'System', icon: Monitor },
]

function fmtDate(iso?: string | null) {
  if (!iso) return null
  const d = new Date(iso)
  return Number.isNaN(d.getTime()) ? null : d.toLocaleDateString(undefined, { dateStyle: 'medium' })
}

export function AccountAvatar({ state, size }: { state: LicenseState | null; size: number }) {
  const [broken, setBroken] = useState(false)
  const initials = accountInitials(state)
  const signedIn = !!state?.signedIn && !isGuestLicense(state)
  const radius = size >= 40 ? 'rounded-xl' : 'rounded-[10px]'

  if (state?.avatarUrl && !broken) {
    return (
      <img
        src={state.avatarUrl}
        alt=""
        draggable={false}
        onError={() => setBroken(true)}
        className={`${radius} shrink-0 object-cover`}
        style={{ width: size, height: size }}
      />
    )
  }
  if (signedIn && initials) {
    return (
      <span
        className={`app-avatar-initials ${radius} flex shrink-0 items-center justify-center font-semibold`}
        style={{ width: size, height: size, fontSize: Math.round(size * 0.38) }}
      >
        {initials}
      </span>
    )
  }
  return (
    <span
      className={`${radius} flex shrink-0 items-center justify-center bg-slate-800 text-slate-400`}
      style={{ width: size, height: size }}
    >
      <User size={Math.round(size * 0.5)} strokeWidth={1.75} />
    </span>
  )
}

/** Visual-only switch for menuitemcheckbox rows (the row itself is the button). */
function SwitchVisual({ on }: { on: boolean }) {
  return (
    <span aria-hidden className={`app-switch app-switch-sm pointer-events-none ${on ? 'app-switch-on' : ''}`}>
      <span className="app-switch-knob app-switch-knob-sm" />
    </span>
  )
}

function MenuItem({
  icon,
  label,
  right,
  onSelect,
  role = 'menuitem',
  checked,
  disabled,
  danger,
  title,
}: {
  icon: ReactNode
  label: ReactNode
  right?: ReactNode
  onSelect: () => void
  role?: 'menuitem' | 'menuitemcheckbox'
  checked?: boolean
  disabled?: boolean
  danger?: boolean
  title?: string
}) {
  return (
    <button
      type="button"
      role={role}
      aria-checked={role === 'menuitemcheckbox' ? !!checked : undefined}
      data-mi
      tabIndex={-1}
      disabled={disabled}
      title={title}
      onClick={onSelect}
      className={`app-menu-item ${danger ? 'app-menu-item-danger' : ''}`}
    >
      <span className="app-menu-item-icon">{icon}</span>
      <span className="min-w-0 flex-1 truncate">{label}</span>
      {right}
    </button>
  )
}

function Kbd({ children }: { children: ReactNode }) {
  return <kbd className="app-menu-kbd">{children}</kbd>
}

function SectionLabel({ children }: { children: ReactNode }) {
  return <p className="px-3 pt-2 pb-1 text-[10px] font-semibold tracking-wider text-slate-500 uppercase">{children}</p>
}

/**
 * Account avatar in the TopBar. Hover (with intent delay) peeks the menu;
 * click / Enter / ArrowDown opens it "sticky" with focus on the first item.
 */
export function AccountMenu() {
  const navigate = useNavigate()
  const location = useLocation()
  const { guardGuest } = useGuestLock()
  const [license, setLicense] = useLicenseState()
  const theme = useThemeChoice()
  const settings = useApp((s) => s.settings)

  const [open, setOpen] = useState<OpenMode | null>(null)
  const [rendered, setRendered] = useState(false)
  const [busy, setBusy] = useState<'auth' | null>(null)
  const [update, setUpdate] = useState<UpdateState>({ phase: 'idle' })

  const wrapRef = useRef<HTMLDivElement>(null)
  const triggerRef = useRef<HTMLButtonElement>(null)
  const menuRef = useRef<HTMLDivElement>(null)
  const panelRef = useRef<HTMLDivElement>(null)
  const openTimer = useRef<ReturnType<typeof setTimeout> | null>(null)
  const closeTimer = useRef<ReturnType<typeof setTimeout> | null>(null)
  const pendingFocus = useRef<'first' | 'last' | null>(null)
  const menuId = useId()
  const triggerId = useId()

  const v = accountVisual(license)
  const guest = isGuestLicense(license)
  const signedIn = !!license?.signedIn && !guest
  const isOpen = open !== null
  // portalled (see Floating.tsx) so the glass panel blurs the page, not the TopBar
  const panelStyle = useAnchoredStyle(triggerRef, rendered, { placement: 'bottom-end', offset: 8 })

  const clearTimers = () => {
    if (openTimer.current) clearTimeout(openTimer.current)
    if (closeTimer.current) clearTimeout(closeTimer.current)
    openTimer.current = null
    closeTimer.current = null
  }

  const close = useCallback((restoreFocus = false) => {
    clearTimers()
    setOpen(null)
    if (restoreFocus) triggerRef.current?.focus()
  }, [])

  // keep the panel mounted for the exit animation
  useEffect(() => {
    if (isOpen) {
      setRendered(true)
      return
    }
    const t = setTimeout(() => setRendered(false), EXIT_MS)
    return () => clearTimeout(t)
  }, [isOpen])

  // focus the requested item once the panel is in the DOM
  useEffect(() => {
    if (!isOpen || !rendered || !pendingFocus.current) return
    const items = getItems()
    const target = pendingFocus.current === 'last' ? items[items.length - 1] : items[0]
    pendingFocus.current = null
    target?.focus()
  }, [isOpen, rendered])

  // close on outside click and on route change
  useEffect(() => {
    if (!isOpen) return
    function onDown(e: MouseEvent) {
      const t = e.target as Node
      if (wrapRef.current?.contains(t) || panelRef.current?.contains(t)) return
      close()
    }
    window.addEventListener('mousedown', onDown)
    return () => window.removeEventListener('mousedown', onDown)
  }, [isOpen, close])

  useEffect(() => {
    close()
  }, [location.pathname, close])

  useEffect(() => () => clearTimers(), [])

  function getItems(): HTMLElement[] {
    if (!menuRef.current) return []
    return Array.from(menuRef.current.querySelectorAll<HTMLElement>('[data-mi]')).filter(
      (el) => !(el as HTMLButtonElement).disabled,
    )
  }

  function openSticky(focus: 'first' | 'last' | null) {
    clearTimers()
    pendingFocus.current = focus
    setOpen('sticky')
    if (focus && rendered) {
      // already mounted (e.g. hover-open → keyboard) — focus right away
      requestAnimationFrame(() => {
        const items = getItems()
        ;(focus === 'last' ? items[items.length - 1] : items[0])?.focus()
        pendingFocus.current = null
      })
    }
  }

  function onWrapEnter() {
    if (closeTimer.current) {
      clearTimeout(closeTimer.current)
      closeTimer.current = null
    }
    if (open) return
    if (openTimer.current) clearTimeout(openTimer.current)
    openTimer.current = setTimeout(() => {
      openTimer.current = null
      setOpen((cur) => cur ?? 'hover')
    }, OPEN_DELAY_MS)
  }

  function onWrapLeave() {
    if (openTimer.current) {
      clearTimeout(openTimer.current)
      openTimer.current = null
    }
    if (open !== 'hover') return
    // don't yank the menu away from a keyboard user navigating inside it
    const active = document.activeElement as HTMLElement | null
    const insideMenu = !!active && (wrapRef.current?.contains(active) || panelRef.current?.contains(active))
    if (active && active !== triggerRef.current && insideMenu && active.matches(':focus-visible')) return
    closeTimer.current = setTimeout(() => setOpen((cur) => (cur === 'hover' ? null : cur)), CLOSE_DELAY_MS)
  }

  function onTriggerClick() {
    if (open === 'sticky') close()
    else openSticky(null)
  }

  function onTriggerKeyDown(e: ReactKeyboardEvent) {
    if (e.key === 'ArrowDown' || e.key === 'Enter' || e.key === ' ') {
      e.preventDefault()
      openSticky('first')
    } else if (e.key === 'ArrowUp') {
      e.preventDefault()
      openSticky('last')
    } else if (e.key === 'Escape' && isOpen) {
      e.preventDefault()
      close()
    }
  }

  function onMenuKeyDown(e: ReactKeyboardEvent) {
    const items = getItems()
    if (!items.length) return
    const current = document.activeElement as HTMLElement | null
    const idx = current ? items.indexOf(current) : -1
    const row = current?.closest('[data-mrow]') ?? null

    const pickInRow = (el: HTMLElement) => {
      const r = el.closest('[data-mrow]')
      if (!r) return el
      return (r.querySelector<HTMLElement>('[data-mi][aria-checked="true"]') ?? el) as HTMLElement
    }

    switch (e.key) {
      case 'ArrowDown': {
        e.preventDefault()
        let i = idx
        do i = (i + 1) % items.length
        while (row && items[i].closest('[data-mrow]') === row && i !== idx)
        pickInRow(items[i]).focus()
        break
      }
      case 'ArrowUp': {
        e.preventDefault()
        let i = idx < 0 ? items.length : idx
        do i = (i - 1 + items.length) % items.length
        while (row && items[i].closest('[data-mrow]') === row && i !== idx)
        pickInRow(items[i]).focus()
        break
      }
      case 'ArrowRight':
      case 'ArrowLeft': {
        if (!row) return
        e.preventDefault()
        const rowItems = Array.from(row.querySelectorAll<HTMLElement>('[data-mi]'))
        const ri = rowItems.indexOf(current as HTMLElement)
        const next = e.key === 'ArrowRight' ? (ri + 1) % rowItems.length : (ri - 1 + rowItems.length) % rowItems.length
        rowItems[next]?.focus()
        break
      }
      case 'Home':
        e.preventDefault()
        items[0].focus()
        break
      case 'End':
        e.preventDefault()
        items[items.length - 1].focus()
        break
      case 'Escape':
        e.preventDefault()
        close(true)
        break
      case 'Tab':
        close()
        break
    }
  }

  // ---------- actions ----------

  function go(route: string) {
    close()
    if (guardGuest()) return
    navigate(route)
  }

  async function patchSettings(p: Partial<AppSettings>) {
    if (guardGuest()) return
    const prev = useApp.getState().settings
    if (prev) useApp.setState({ settings: { ...prev, ...p } })
    try {
      const updated = await api.updateSettings(p)
      useApp.setState({ settings: updated })
    } catch (err) {
      if (prev) useApp.setState({ settings: prev })
      notify('error', 'Could not save setting', String(err))
    }
  }

  async function checkUpdates() {
    if (guardGuest()) return
    if (update.phase === 'done' && update.res.ok && update.res.updateAvailable) {
      go('/account')
      return
    }
    setUpdate({ phase: 'checking' })
    try {
      const res = await api.checkUpdates()
      setUpdate({ phase: 'done', res })
    } catch (err) {
      setUpdate({ phase: 'done', res: { ok: false, error: String(err), currentVersion: APP_VERSION } })
    }
  }

  async function signIn() {
    if (!isElectron) {
      go('/account')
      return
    }
    setBusy('auth')
    const res = await api.startAuth()
    setBusy(null)
    if (res.ok && res.state) {
      setLicense(res.state)
      notify('success', 'Signed in', res.state.userName ?? res.state.email)
    } else {
      notify('warn', 'Sign in failed', res.error)
    }
  }

  async function signOut() {
    close()
    const ok = await confirmAction({
      title: 'Sign out of DevTune?',
      message: 'This device’s seat will be freed. Your projects and settings stay on this computer.',
      confirmLabel: 'Sign out',
      variant: 'warning',
    })
    if (!ok) return
    setBusy('auth')
    const res = await api.signOutAuth()
    setBusy(null)
    if (res.ok && res.state) {
      setLicense(res.state)
      notify('info', 'Signed out', 'This device seat has been freed.')
    } else {
      notify('error', 'Sign out failed', res.error)
    }
  }

  function openWebsite() {
    close()
    if (guardGuest()) return
    void api.openExternal(license?.serverUrl || 'https://devtune.app')
  }

  function showShortcuts() {
    close()
    if (guardGuest()) return
    openShortcutHelp()
  }

  // ---------- derived ----------

  const notificationsOn = !!settings && (settings.notifyCrash || settings.notifyBuild || settings.notifyUpdates)
  const licenseExpiry = fmtDate(license?.expiresAt)
  const showMeta = signedIn && (licenseExpiry || license?.seatLimit != null || license?.inGrace)

  let updateRight: ReactNode = <span className="text-[11px] text-slate-500 tabular-nums">v{APP_VERSION}</span>
  if (update.phase === 'checking') {
    updateRight = <Loader2 size={13} className="animate-spin text-slate-400" />
  } else if (update.phase === 'done') {
    const r = update.res
    if (!r.ok) {
      updateRight = (
        <span className="flex items-center gap-1 text-[11px] text-amber-400" title={r.error}>
          <AlertTriangle size={12} /> Failed
        </span>
      )
    } else if (r.updateAvailable && r.latest) {
      updateRight = (
        <span className="rounded-full border border-accent/40 bg-accent/10 px-2 py-0.5 text-[10px] font-semibold text-accent">
          v{r.latest.version} ready
        </span>
      )
    } else {
      updateRight = (
        <span className="flex items-center gap-1 text-[11px] text-emerald-400">
          <CheckCircle2 size={12} /> Up to date
        </span>
      )
    }
  }

  return (
    <div ref={wrapRef} className="relative" onMouseEnter={onWrapEnter} onMouseLeave={onWrapLeave}>
      <button
        ref={triggerRef}
        id={triggerId}
        type="button"
        aria-haspopup="menu"
        aria-expanded={isOpen}
        aria-controls={isOpen ? menuId : undefined}
        aria-label={`Account menu — ${v.title}, ${v.badge}`}
        onClick={onTriggerClick}
        onKeyDown={onTriggerKeyDown}
        className={`app-account-trigger press ${isOpen ? 'app-account-trigger-open' : ''}`}
      >
        {license ? <AccountAvatar state={license} size={30} /> : <span className="skeleton h-[30px] w-[30px] rounded-[10px]" />}
        {license && <span aria-hidden className={`app-account-dot ${TONE_DOT[v.tone]}`} />}
      </button>

      {rendered && (
        <FloatingPortal>
        <div
          ref={panelRef}
          className="app-frost-popover app-menu-panel w-[21rem] overflow-hidden rounded-2xl border border-edge shadow-2xl"
          style={panelStyle}
          data-state={isOpen ? 'open' : 'closed'}
        >
          {/* header */}
          <div className="app-menu-header px-4 pt-4 pb-3.5">
            <div className="flex items-center gap-3">
              <AccountAvatar state={license} size={44} />
              <div className="min-w-0 flex-1">
                <div className="flex items-center gap-2">
                  <p className="truncate text-sm font-semibold text-white">
                    {signedIn ? (license?.userName ?? v.title) : v.title}
                  </p>
                </div>
                <p className="truncate text-xs text-slate-500">
                  {signedIn
                    ? (license?.email ?? 'DevTune account')
                    : guest
                      ? 'Browsing without an account'
                      : 'Sign in to activate this device'}
                </p>
              </div>
              <span className={`shrink-0 rounded-full border px-2 py-0.5 text-[10px] font-semibold whitespace-nowrap ${TONE_BADGE[v.tone]}`}>
                {v.badge}
              </span>
            </div>

            {showMeta && (
              <dl className="mt-3 grid grid-cols-2 gap-px overflow-hidden rounded-xl border border-edge bg-edge text-xs">
                <div className="bg-panel2 px-3 py-2">
                  <dt className="text-[10px] font-medium tracking-wide text-slate-500 uppercase">
                    {license?.inGrace ? 'Status' : 'License'}
                  </dt>
                  <dd className={`mt-0.5 truncate font-medium ${license?.inGrace ? 'text-amber-400' : 'text-slate-200'}`}>
                    {license?.inGrace
                      ? 'Reconnect to verify'
                      : license?.tier === 'freeapp' && license.daysRemaining != null
                        ? `Trial · ${license.daysRemaining} day${license.daysRemaining === 1 ? '' : 's'} left`
                        : licenseExpiry
                          ? `Until ${licenseExpiry}`
                          : 'No expiry'}
                  </dd>
                </div>
                <div className="bg-panel2 px-3 py-2">
                  <dt className="text-[10px] font-medium tracking-wide text-slate-500 uppercase">Seats</dt>
                  <dd className="mt-0.5 truncate font-medium text-slate-200">
                    {license?.seatLimit != null
                      ? `${license.seatsUsed ?? '—'} of ${license.seatLimit} device${license.seatLimit === 1 ? '' : 's'}`
                      : '—'}
                  </dd>
                </div>
              </dl>
            )}

            {!signedIn && (
              <button
                type="button"
                onClick={signIn}
                disabled={busy === 'auth'}
                className="press mt-3 flex w-full items-center justify-center gap-2 rounded-xl bg-accent px-3 py-2 text-sm font-semibold text-accent-fg hover:bg-cyan-300 disabled:opacity-60"
              >
                {busy === 'auth' ? <Loader2 size={15} className="animate-spin" /> : <LogIn size={15} />}
                Sign in with DevTune
              </button>
            )}
          </div>

          <div
            ref={menuRef}
            id={menuId}
            role="menu"
            aria-labelledby={triggerId}
            onKeyDown={onMenuKeyDown}
            className="max-h-[min(34rem,calc(100vh-11rem))] overflow-y-auto border-t border-edge p-1.5"
          >
            <div role="group" aria-label="Go to">
              <MenuItem
                icon={<KeyRound size={15} />}
                label="Account & license"
                right={<ChevronRight size={14} className="text-slate-500" />}
                onSelect={() => go('/account')}
              />
              <MenuItem icon={<SettingsIcon size={15} />} label="Settings" right={<Kbd>Ctrl ,</Kbd>} onSelect={() => go('/settings')} />
              <MenuItem
                icon={<Network size={15} />}
                label="Network control"
                right={<ChevronRight size={14} className="text-slate-500" />}
                onSelect={() => go('/network')}
              />
            </div>

            <div role="separator" className="app-menu-sep" />

            <div role="group" aria-label="Appearance">
              <SectionLabel>Appearance</SectionLabel>
              <div data-mrow className="flex flex-wrap items-center gap-1.5 px-3 pb-2">
                {THEMES.map((t) => {
                  const active = theme.theme === t.id
                  return (
                    <button
                      key={t.id}
                      type="button"
                      role="menuitemradio"
                      aria-checked={active}
                      aria-label={`${t.name} theme`}
                      title={t.name}
                      data-mi
                      tabIndex={-1}
                      onClick={() => setThemeChoice({ theme: t.id })}
                      className={`app-menu-swatch ${active ? 'app-menu-swatch-active' : ''}`}
                      style={{ background: t.surface[theme.resolved] }}
                    >
                      <span className="absolute inset-[5px] rounded-full" style={{ background: t.accent[theme.resolved] }} />
                    </button>
                  )
                })}
              </div>
              <div data-mrow className="mx-3 mb-1.5 grid grid-cols-3 gap-0.5 rounded-xl border border-edge bg-panel2 p-0.5">
                {MODE_OPTIONS.map((m) => {
                  const Icon = m.icon
                  const active = theme.mode === m.id
                  return (
                    <button
                      key={m.id}
                      type="button"
                      role="menuitemradio"
                      aria-checked={active}
                      data-mi
                      tabIndex={-1}
                      onClick={() => setThemeChoice({ mode: m.id })}
                      className={`app-menu-seg ${active ? 'app-menu-seg-active' : ''}`}
                    >
                      <Icon size={13} /> {m.label}
                    </button>
                  )
                })}
              </div>
            </div>

            <div role="separator" className="app-menu-sep" />

            <div role="group" aria-label="Quick settings">
              <SectionLabel>Quick settings</SectionLabel>
              <MenuItem
                role="menuitemcheckbox"
                checked={!!settings?.closeToTray}
                disabled={!settings}
                icon={<Minimize2 size={15} />}
                label="Close to tray"
                right={<SwitchVisual on={!!settings?.closeToTray} />}
                onSelect={() => patchSettings({ closeToTray: !settings?.closeToTray })}
              />
              <MenuItem
                role="menuitemcheckbox"
                checked={!!settings?.launchAtLogin}
                disabled={!settings}
                icon={<Power size={15} />}
                label="Launch at Windows sign-in"
                right={<SwitchVisual on={!!settings?.launchAtLogin} />}
                onSelect={() => patchSettings({ launchAtLogin: !settings?.launchAtLogin })}
              />
              <MenuItem
                role="menuitemcheckbox"
                checked={notificationsOn}
                disabled={!settings}
                icon={<Bell size={15} />}
                label="Desktop notifications"
                title="Crash, build and update alerts"
                right={<SwitchVisual on={notificationsOn} />}
                onSelect={() => {
                  const next = !notificationsOn
                  void patchSettings({ notifyCrash: next, notifyBuild: next, notifyUpdates: next })
                }}
              />
            </div>

            <div role="separator" className="app-menu-sep" />

            <div role="group" aria-label="Help">
              <MenuItem
                icon={<RefreshCw size={15} className={update.phase === 'checking' ? 'animate-spin' : ''} />}
                label={update.phase === 'checking' ? 'Checking for updates…' : 'Check for updates'}
                right={updateRight}
                onSelect={checkUpdates}
              />
              <MenuItem icon={<Keyboard size={15} />} label="Keyboard shortcuts" right={<Kbd>Ctrl /</Kbd>} onSelect={showShortcuts} />
              <MenuItem
                icon={<Globe size={15} />}
                label="DevTune website"
                right={<ExternalLink size={13} className="text-slate-500" />}
                onSelect={openWebsite}
              />
            </div>

            <div role="separator" className="app-menu-sep" />

            {signedIn ? (
              <MenuItem
                danger
                icon={busy === 'auth' ? <Loader2 size={15} className="animate-spin" /> : <LogOut size={15} />}
                label="Sign out"
                disabled={busy === 'auth' || !isElectron}
                title={!isElectron ? 'Available in the desktop app' : undefined}
                onSelect={signOut}
              />
            ) : (
              <MenuItem
                icon={busy === 'auth' ? <Loader2 size={15} className="animate-spin" /> : <LogIn size={15} />}
                label={guest ? 'Sign in to unlock everything' : 'Sign in with DevTune'}
                disabled={busy === 'auth'}
                onSelect={signIn}
              />
            )}
          </div>

          <div className="flex items-center justify-between border-t border-edge px-4 py-2 text-[10px] text-slate-500">
            <span>DevFlow Manager v{APP_VERSION}</span>
            <span className="flex items-center gap-1">
              <Kbd>↑↓</Kbd> navigate <Kbd>Esc</Kbd> close
            </span>
          </div>
        </div>
        </FloatingPortal>
      )}
    </div>
  )
}
