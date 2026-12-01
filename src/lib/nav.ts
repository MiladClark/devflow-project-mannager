import {
  LayoutDashboard,
  FolderKanban,
  ScrollText,
  Plug,
  Wrench,
  KeyRound,
  Settings as SettingsIcon,
  Activity,
  Package,
  Network,
  DatabaseZap,
  Container,
  Layers,
  HardDrive,
  Waypoints,
  Workflow,
  Server,
  type LucideIcon,
} from 'lucide-react'

export interface NavPage {
  label: string
  /** route, optionally with a query (`/containers?tab=images` deep-links a tab) */
  to: string
  icon: LucideIcon
  /** longer name for the command palette / search / shortcut sheet */
  title?: string
  /** extra search terms (palette + top-bar search) */
  keywords?: string
  /**
   * Nested items (one level). The parent stays a link to its own route; the
   * children render as a collapsible sub-list and propagate their active state
   * up to the parent.
   */
  children?: NavPage[]
  /** children resolved at runtime (e.g. one entry per saved SSH server) */
  dynamic?: 'servers'
  /** runtime status dot for dynamic children */
  status?: 'ok' | 'busy' | 'error' | 'off'
  /** small runtime badge next to the label (e.g. PROD) */
  badge?: { text: string; tone: 'rose' | 'amber' | 'sky' }
}

export interface NavGroup {
  id: string
  title: string
  pages: NavPage[]
}

/**
 * Sidebar groups — ordered by daily-use priority (workspace → system → data).
 * Account and Settings moved to the account menu in the TopBar; they stay
 * searchable through APP_PAGES below.
 */
export const NAV_GROUPS: NavGroup[] = [
  {
    id: 'workspace',
    title: 'Workspace',
    pages: [
      { label: 'Dashboard', to: '/', icon: LayoutDashboard },
      { label: 'Projects', to: '/projects', icon: FolderKanban },
      { label: 'Build & Setup', to: '/build', icon: Package },
      { label: 'Logs', to: '/logs', icon: ScrollText },
    ],
  },
  {
    id: 'system',
    title: 'System',
    pages: [
      { label: 'System Health', to: '/system', icon: Activity },
      { label: 'Network', to: '/network', icon: Network },
      { label: 'App and Tools', to: '/tools', icon: Wrench },
    ],
  },
  {
    id: 'data',
    title: 'Data',
    pages: [
      {
        label: 'Explorer',
        title: 'Data Explorer',
        to: '/data',
        icon: DatabaseZap,
        keywords: 'database sql query tables postgres mysql mariadb sqlite mongodb redis',
      },
      {
        label: 'Containers',
        title: 'Docker Containers',
        to: '/containers',
        icon: Container,
        keywords: 'docker compose',
        children: [
          { label: 'Images', title: 'Docker Images', to: '/containers?tab=images', icon: Layers, keywords: 'docker pull' },
          { label: 'Volumes', title: 'Docker Volumes', to: '/containers?tab=volumes', icon: HardDrive, keywords: 'docker storage' },
          { label: 'Networks', title: 'Docker Networks', to: '/containers?tab=networks', icon: Waypoints, keywords: 'docker' },
          { label: 'Compose', title: 'Docker Compose', to: '/containers?tab=compose', icon: Workflow, keywords: 'docker stack' },
        ],
      },
      {
        label: 'Servers',
        title: 'Remote Servers',
        to: '/servers',
        icon: Server,
        keywords: 'ssh remote vps hosts systemd services terminal metrics',
        dynamic: 'servers',
      },
      { label: 'Connections', title: 'DB Connections', to: '/connections', icon: Plug, keywords: 'database credentials env' },
    ],
  },
]

/** Pages reachable from the account menu (not the sidebar). */
export const APP_PAGES: NavPage[] = [
  { label: 'Account', to: '/account', icon: KeyRound },
  { label: 'Settings', to: '/settings', icon: SettingsIcon },
]

/** Display name outside the sidebar (palette, search, shortcut sheet). */
export function pageTitle(p: NavPage): string {
  return p.title ?? p.label
}

/** Flat top-level page list — Ctrl+1–9 shortcuts and the shortcut sheet (no deep links). */
export const PAGES: NavPage[] = [...NAV_GROUPS.flatMap((g) => g.pages), ...APP_PAGES]

/** Everything navigable, deep links included — command palette and top-bar search. */
export const SEARCHABLE_PAGES: NavPage[] = [
  ...NAV_GROUPS.flatMap((g) => g.pages.flatMap((p) => [p, ...(p.children ?? [])])),
  ...APP_PAGES,
]

// ---------------------------------------------------------------- active state

function splitTo(to: string): { path: string; params: URLSearchParams } {
  const i = to.indexOf('?')
  return i === -1 ? { path: to, params: new URLSearchParams() } : { path: to.slice(0, i), params: new URLSearchParams(to.slice(i + 1)) }
}

/** Does `to` (path + optional query) match the current location? Sub-routes (`/containers/:id`) count. */
export function navMatches(to: string, pathname: string, search: string): boolean {
  const t = splitTo(to)
  if (t.path === '/') return pathname === '/'
  if (pathname !== t.path && !pathname.startsWith(t.path + '/')) return false
  if ([...t.params.keys()].length === 0) return true
  // a query-qualified link only matches its own page, not sub-routes
  if (pathname !== t.path) return false
  const cur = new URLSearchParams(search)
  for (const [k, v] of t.params) if (cur.get(k) !== v) return false
  return true
}

export type NavActive = 'self' | 'child' | null

/**
 * Active state of a sidebar item: `self` when its own route is current (and no
 * child deep link claims it), `child` when one of its children is current.
 */
export function navActive(page: NavPage, pathname: string, search: string): NavActive {
  const child = page.children?.some((c) => navMatches(c.to, pathname, search))
  if (child) return 'child'
  return navMatches(page.to, pathname, search) ? 'self' : null
}

/** Stable id for a parent item (persisted open/closed state). */
export function navItemId(page: NavPage): string {
  return splitTo(page.to).path
}
