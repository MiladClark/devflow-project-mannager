import type { LucideIcon } from 'lucide-react'
import type { Framework } from '../../shared/types'

export type SearchKind =
  | 'project'
  | 'page'
  | 'section'
  | 'setting'
  | 'action'
  | 'container'
  | 'image'
  | 'volume'
  | 'network'
  | 'compose'
  | 'server'
  | 'connection'
  | 'datasource'
  | 'script'
  | 'envfile'
  | 'envkey'
  | 'tool'
  | 'theme'

/** The filter chips in the search panel. */
export type SearchGroup = 'projects' | 'pages' | 'settings' | 'actions' | 'docker' | 'servers' | 'data' | 'scripts' | 'env' | 'tools'

export type BadgeTone = 'neutral' | 'accent' | 'emerald' | 'amber' | 'rose' | 'sky' | 'violet'

export interface SearchItem {
  /** stable across rebuilds — used for recents and React keys */
  id: string
  kind: SearchKind
  title: string
  /** shown dimmed after the title: a path, a command, an image… */
  subtitle?: string
  /** where it lives, e.g. ["Projects", "shop", "Settings"] — shown and searched */
  crumbs?: string[]
  /** hidden search terms */
  keywords?: string
  icon: LucideIcon
  /** draw the project's framework logo instead of `icon` */
  framework?: Framework
  /** route to open (may carry ?tab= / ?focus=) */
  to?: string
  /** something to do instead of (or before) navigating */
  run?: () => unknown
  /** the result belongs to this project (ranked first while you're in it) */
  projectId?: string
  /** states for is: filters ("running", "dirty"…) */
  flags?: string[]
  /** values for key: filters (port, framework, pm, project, branch, engine) */
  facets?: Record<string, string | number | (string | number)[] | undefined>
  badges?: { text: string; tone: BadgeTone }[]
  /** ranking nudge: + for primary things, − for very specific ones */
  boost?: number
}

/** Build a route that opens a page and highlights the element whose text is `focus`. */
export function withFocus(to: string, focus?: string): string {
  if (!focus) return to
  return `${to}${to.includes('?') ? '&' : '?'}focus=${encodeURIComponent(focus)}`
}
