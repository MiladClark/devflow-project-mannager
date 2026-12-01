import {
  LayoutDashboard,
  FolderKanban,
  ScrollText,
  Database,
  Plug,
  Wrench,
  KeyRound,
  Settings as SettingsIcon,
  Activity,
  Package,
  Network,
  type LucideIcon,
} from 'lucide-react'

export interface NavPage {
  label: string
  to: string
  icon: LucideIcon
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
      { label: 'Database', to: '/database', icon: Database },
      { label: 'Connections', to: '/connections', icon: Plug },
    ],
  },
]

/** Pages reachable from the account menu (not the sidebar). */
export const APP_PAGES: NavPage[] = [
  { label: 'Account', to: '/account', icon: KeyRound },
  { label: 'Settings', to: '/settings', icon: SettingsIcon },
]

/** Flat page list — SearchBox, command palette, Ctrl+1–9 shortcuts. */
export const PAGES: NavPage[] = [...NAV_GROUPS.flatMap((g) => g.pages), ...APP_PAGES]
