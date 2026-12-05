/**
 * The fixed part of the search index: every page, every tab of a page, every
 * app setting and every tool. Settings and sections open their page with
 * `?focus=<visible text>`; useFocusTarget() scrolls to that text and flashes it,
 * so a page needs no anchors of its own to be searchable.
 */
import {
  Activity,
  AppWindow,
  Bell,
  Box,
  Cable,
  Code2,
  Container,
  Cpu,
  DatabaseZap,
  FileText,
  FolderCog,
  Gauge,
  GitBranch,
  Globe,
  HardDrive,
  KeyRound,
  Keyboard,
  Layers,
  LayoutGrid,
  ListTree,
  Lock,
  MonitorSmartphone,
  Network,
  Package,
  Palette,
  Plug,
  Plus,
  Power,
  Rows3,
  SaveAll,
  ScrollText,
  Server,
  Settings as SettingsIcon,
  ShieldCheck,
  SquareTerminal,
  Type,
  Unplug,
  UserRound,
  Wrench,
  Zap,
} from 'lucide-react'
import type { LucideIcon } from 'lucide-react'
import { SEARCHABLE_PAGES, pageTitle } from '../nav'
import { TOOLS, TOOL_CATEGORIES } from '../../shared/tools'
import { THEMES } from '../theme'
import { withFocus, type SearchItem } from './types'

// ---------------------------------------------------------------- pages

const PAGE_KEYWORDS: Record<string, string> = {
  '/': 'home overview summary stats running services resources',
  '/projects': 'list all apps repositories folders import scan',
  '/build': 'package installer release export production electron nsis portable zip',
  '/logs': 'output console stdout stderr errors',
  '/system': 'health cpu memory ram processes performance monitor',
  '/network': 'firewall internet traffic bandwidth adapters wifi ethernet block',
  '/tools': 'install apps node git docker python editors winget versions',
  '/account': 'license sign in login subscription pro trial plan updates',
  '/settings': 'preferences options configuration',
}

function pageItems(): SearchItem[] {
  const out: SearchItem[] = SEARCHABLE_PAGES.map((pg) => ({
    id: `page:${pg.to}`,
    kind: 'page' as const,
    title: pageTitle(pg),
    subtitle: pg.title && pg.title !== pg.label ? pg.label : undefined,
    keywords: [pg.keywords, PAGE_KEYWORDS[pg.to]].filter(Boolean).join(' '),
    icon: pg.icon,
    to: pg.to,
    boost: 6,
  }))
  out.push({ id: 'page:/new', kind: 'page', title: 'Create New Project', keywords: 'new scaffold template vite next react vue create app', icon: Plus, to: '/new', boost: 4 })
  return out
}

// ---------------------------------------------------------------- sections (tabs inside pages)

interface SectionDef {
  title: string
  page: string
  to: string
  icon: LucideIcon
  keywords?: string
  focus?: string
}

const SECTIONS: SectionDef[] = [
  // Network
  { title: 'Network overview', page: 'Network', to: '/network', icon: LayoutGrid, keywords: 'adapters status speed' },
  { title: 'Apps using the network', page: 'Network', to: '/network?tab=apps', icon: Rows3, keywords: 'per-app traffic block internet firewall bandwidth processes' },
  { title: 'Live connections', page: 'Network', to: '/network?tab=connections', icon: Unplug, keywords: 'tcp udp sockets remote addresses listening established' },
  { title: 'Rules & automation', page: 'Network', to: '/network?tab=rules', icon: Zap, keywords: 'firewall rules schedule block allow automation' },
  // Account
  { title: 'App Updates', page: 'Account', to: '/account', focus: 'App Updates', icon: Package, keywords: 'update version check now download install release' },
  { title: 'Signed in account', page: 'Account', to: '/account', focus: 'Signed in', icon: UserRound, keywords: 'email user sign out logout' },
  { title: 'Free trial', page: 'Account', to: '/account', focus: 'Free trial', icon: Lock, keywords: 'trial days left license pro upgrade' },
  { title: 'DevTune Server', page: 'Account', to: '/account', focus: 'DevTune Server', icon: Server, keywords: 'license server revalidate connection' },
  // System health
  { title: 'Dev process monitor', page: 'System Health', to: '/system', focus: 'Dev process monitor', icon: Activity, keywords: 'processes node cpu memory kill' },
  { title: 'System CPU & memory', page: 'System Health', to: '/system', focus: 'System CPU', icon: Cpu, keywords: 'usage load ram' },
  // Connections
  { title: 'Saved connections', page: 'DB Connections', to: '/connections', focus: 'Saved connections', icon: Plug, keywords: 'database credentials list' },
  { title: 'Import from Docker', page: 'DB Connections', to: '/connections', focus: 'Import from Docker', icon: Container, keywords: 'containers postgres mysql detect' },
  { title: 'Attached to projects', page: 'DB Connections', to: '/connections', focus: 'Attached to projects', icon: FolderCog, keywords: 'project env DATABASE_URL apply' },
  // Dashboard
  { title: 'Running services', page: 'Dashboard', to: '/', focus: 'Running Services', icon: Activity, keywords: 'active dev servers' },
  { title: 'Resources', page: 'Dashboard', to: '/', focus: 'Resources', icon: Gauge, keywords: 'cpu memory usage' },
]

function sectionItems(): SearchItem[] {
  return SECTIONS.map((s) => ({
    id: `section:${s.to}:${s.focus ?? s.title}`,
    kind: 'section' as const,
    title: s.title,
    crumbs: [s.page],
    keywords: s.keywords,
    icon: s.icon,
    to: withFocus(s.to, s.focus),
    boost: 2,
  }))
}

// ---------------------------------------------------------------- app settings

interface SettingDef {
  title: string
  section: string
  /** visible text to scroll to; defaults to title */
  focus?: string
  keywords?: string
  icon: LucideIcon
}

const APP_SETTINGS: SettingDef[] = [
  { title: 'App behavior', section: 'Settings', icon: SettingsIcon, keywords: 'startup tray notifications' },
  { title: 'Launch DevFlow when Windows starts', section: 'App behavior › Startup', icon: Power, keywords: 'autostart login boot startup run at login' },
  { title: 'Start minimized', section: 'App behavior › Startup', icon: Power, keywords: 'hidden background login' },
  { title: 'Open the output folder after a successful build', section: 'App behavior › Build', icon: FolderCog, keywords: 'dist build reveal explorer' },
  { title: 'Close to tray', section: 'App behavior › Tray & notifications', icon: AppWindow, keywords: 'system tray minimize background keep running' },
  { title: 'Notify when a dev server crashes', section: 'App behavior › Tray & notifications', icon: Bell, keywords: 'notification crash alert' },
  { title: 'Notify when a build finishes', section: 'App behavior › Tray & notifications', icon: Bell, keywords: 'notification build done' },
  { title: 'Notify when an app update is available', section: 'App behavior › Tray & notifications', icon: Bell, keywords: 'notification update' },
  { title: 'Runtime & editor', section: 'Settings', icon: Code2, keywords: 'defaults package manager editor node' },
  { title: 'Default package manager', section: 'Runtime & editor', icon: Package, keywords: 'npm pnpm yarn bun' },
  { title: 'Preferred editor', section: 'Runtime & editor', icon: Code2, keywords: 'vscode visual studio code cursor open in editor' },
  { title: 'Node version manager', section: 'Runtime & editor', icon: Code2, keywords: 'fnm nvm volta node version' },
  { title: 'Local HTTPS', section: 'Settings', icon: ShieldCheck, keywords: 'https ssl tls certificate domains caddy mkcert' },
  { title: 'Enable local HTTPS domains', section: 'Local HTTPS', icon: ShieldCheck, keywords: 'https .test domain slug caddy certificate' },
  { title: 'Domain suffix', section: 'Local HTTPS', icon: Globe, keywords: '.test .localhost tld' },
  { title: 'Start Caddy with DevFlow', section: 'Local HTTPS', icon: Globe, keywords: 'reverse proxy caddy autostart' },
  { title: 'Backup & restore', section: 'Settings', icon: SaveAll, keywords: 'export import backup passwords migrate merge replace' },
  { title: 'Appearance', section: 'Settings', icon: Palette, keywords: 'theme color dark light font' },
  { title: 'Color mode', section: 'Appearance', focus: 'Mode', icon: MonitorSmartphone, keywords: 'dark light system mode' },
  { title: 'Color theme', section: 'Appearance', icon: Palette, keywords: 'accent ocean violet emerald sunset rose' },
  { title: 'Font', section: 'Appearance', icon: Type, keywords: 'typeface font size text' },
  { title: 'Projects & ports', section: 'Settings', icon: FolderCog, keywords: 'projects directory ports rules' },
  { title: 'Default projects directory', section: 'Projects & ports', icon: FolderCog, keywords: 'workspace folder path scan' },
  { title: 'Port rules', section: 'Projects & ports', icon: Cable, keywords: 'reserved ports block range occupied listening' },
]

function settingItems(): SearchItem[] {
  return APP_SETTINGS.map((s) => ({
    id: `setting:${s.title}`,
    kind: 'setting' as const,
    title: s.title,
    crumbs: s.section === 'Settings' ? ['Settings'] : ['Settings', ...s.section.split(' › ')],
    keywords: s.keywords,
    icon: s.icon,
    to: withFocus('/settings', s.focus ?? s.title),
    boost: 1,
  }))
}

// ---------------------------------------------------------------- tools

function toolItems(): SearchItem[] {
  const cat = Object.fromEntries(TOOL_CATEGORIES.map((c) => [c.key, c.label]))
  return TOOLS.map((t) => ({
    id: `tool:${t.id}`,
    kind: 'tool' as const,
    title: t.name,
    subtitle: t.description,
    crumbs: ['App and Tools', cat[t.category] ?? t.category],
    keywords: [t.id, t.cmd, t.winget, t.category].filter(Boolean).join(' '),
    icon: Wrench,
    to: withFocus('/tools', t.name),
  }))
}

// ---------------------------------------------------------------- page tabs for dynamic records

export const CONTAINER_TABS: { id: string; title: string; icon: LucideIcon; keywords: string }[] = [
  { id: 'logs', title: 'Logs', icon: FileText, keywords: 'output stdout' },
  { id: 'stats', title: 'Stats', icon: Activity, keywords: 'cpu memory network io' },
  { id: 'env', title: 'Environment', icon: KeyRound, keywords: 'env variables' },
  { id: 'mounts', title: 'Mounts', icon: HardDrive, keywords: 'volumes bind' },
  { id: 'labels', title: 'Labels', icon: Layers, keywords: 'compose labels' },
  { id: 'terminal', title: 'Terminal', icon: SquareTerminal, keywords: 'exec shell bash sh' },
]

export const SERVER_TABS: { id: string; title: string; icon: LucideIcon; keywords: string }[] = [
  { id: 'services', title: 'Services', icon: ListTree, keywords: 'systemd units nginx docker' },
  { id: 'processes', title: 'Processes', icon: Rows3, keywords: 'top ps kill cpu memory' },
  { id: 'logs', title: 'Logs', icon: ScrollText, keywords: 'journalctl syslog' },
  { id: 'tunnels', title: 'Tunnels', icon: Cable, keywords: 'port forward ssh tunnel' },
  { id: 'terminal', title: 'Terminal', icon: SquareTerminal, keywords: 'ssh shell console' },
]

/** Project tabs (ProjectDetail ?tab=). */
export const PROJECT_TABS: { id: string; title: string; icon: LucideIcon; keywords: string }[] = [
  { id: 'logs', title: 'Logs', icon: ScrollText, keywords: 'output console dev server stdout errors' },
  { id: 'monitor', title: 'Monitor', icon: Gauge, keywords: 'cpu memory stats chart usage performance' },
  { id: 'terminal', title: 'Terminal', icon: SquareTerminal, keywords: 'shell console powershell cmd command line' },
  {
    id: 'git',
    title: 'Git',
    icon: GitBranch,
    keywords:
      'git version control branches branch switch checkout commits history log diff changes stage unstage commit push pull fetch merge rebase cherry-pick stash tags remote origin pull request pr github review blame',
  },
  { id: 'env', title: '.env files', icon: KeyRound, keywords: 'environment variables env files secrets keys dotenv' },
  { id: 'health', title: 'Health', icon: ShieldCheck, keywords: 'diagnostics checks dependencies outdated audit vulnerabilities problems' },
  { id: 'scripts', title: 'Scripts', icon: Box, keywords: 'npm scripts package.json run tasks' },
  { id: 'stack', title: 'Compose stack', icon: Container, keywords: 'docker compose services containers stack' },
  { id: 'settings', title: 'Project settings', icon: SettingsIcon, keywords: 'configuration options run command build command port node' },
]

/** Fields of the project Settings tab — `focus` is the visible label. */
export const PROJECT_SETTINGS: { title: string; focus: string; keywords: string; icon: LucideIcon }[] = [
  { title: 'Run command', focus: 'Run command', keywords: 'dev start script command npm pnpm', icon: SquareTerminal },
  { title: 'Build command', focus: 'Build command', keywords: 'build script production', icon: Package },
  { title: 'Preferred port', focus: 'Preferred port', keywords: 'port localhost url listen', icon: Cable },
  { title: 'Auto-start dev server', focus: 'Auto-start dev server when DevFlow launches', keywords: 'autostart launch startup', icon: Power },
  { title: 'Node version', focus: 'Node version', keywords: 'node nvmrc engines fnm nvm volta', icon: Code2 },
  { title: 'Local HTTPS domain slug', focus: 'Domain slug', keywords: 'https .test domain caddy', icon: Globe },
  { title: 'Docker Compose file', focus: 'Compose file (relative path)', keywords: 'docker compose stack yml', icon: Container },
  { title: 'Pinned scripts', focus: 'Pinned scripts', keywords: 'scripts pin favorite', icon: Box },
  { title: 'Environment overrides', focus: 'Environment overrides', keywords: 'env variables runtime override', icon: KeyRound },
  { title: 'Detected from project files', focus: 'Detected from project files', keywords: 'package manager framework lockfile nvmrc inspect', icon: Network },
]

// ---------------------------------------------------------------- shortcuts & themes

export const SHORTCUT_ITEMS: { title: string; keys: string; keywords: string }[] = [
  { title: 'Command palette', keys: 'Ctrl+K', keywords: 'commands run quick' },
  { title: 'Focus search', keys: '/', keywords: 'find search' },
  { title: 'Keyboard shortcuts', keys: 'Ctrl+/', keywords: 'help keys hotkeys' },
  { title: 'Open settings', keys: 'Ctrl+,', keywords: 'preferences' },
]

export function themeIds(): { id: string; name: string }[] {
  return THEMES.map((t) => ({ id: t.id, name: t.name }))
}

export const KeyboardIcon = Keyboard
export const DataIcon = DatabaseZap

let staticCache: SearchItem[] | null = null
/** Pages, sections, settings and tools — built once. */
export function staticItems(): SearchItem[] {
  staticCache ??= [...pageItems(), ...sectionItems(), ...settingItems(), ...toolItems()]
  return staticCache
}
