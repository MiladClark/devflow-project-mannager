/**
 * The live search index: the fixed catalog plus everything DevFlow knows right
 * now — projects (with their tabs, settings fields, scripts, .env files and
 * variable names), Docker objects, SSH servers, database sources, saved
 * connections, actions and themes.
 */
import { useEffect, useMemo } from 'react'
import { useNavigate } from 'react-router-dom'
import {
  Box,
  Container,
  DatabaseZap,
  Download,
  ExternalLink,
  FileKey2,
  FolderOpen,
  FolderPlus,
  Hammer,
  HardDrive,
  Import,
  Keyboard,
  KeyRound,
  Layers,
  Monitor,
  Moon,
  Network as NetworkIcon,
  Package,
  PackageOpen,
  Palette,
  Play,
  Plug,
  Plus,
  RefreshCw,
  RotateCcw,
  Server,
  Square,
  SquareCode,
  Sun,
  Waypoints,
  Workflow,
} from 'lucide-react'
import { useApp } from '../../state/store'
import { useDocker } from '../../state/docker'
import { useRemote } from '../../state/remote'
import { useData } from '../../state/data'
import { api } from '../ipc'
import { useBuildNavigation } from '../buildNav'
import { openShortcutHelp } from '../app-events'
import { getThemeChoice, setThemeChoice } from '../theme'
import { notify } from '../../state/notifications'
import { CONTAINER_TABS, PROJECT_SETTINGS, PROJECT_TABS, SERVER_TABS, SHORTCUT_ITEMS, staticItems, themeIds } from './catalog'
import { ensureSearchExtras, useSearchExtras } from './extras'
import { withFocus, type SearchItem } from './types'
import type { Project } from '../../shared/types'

const ENGINE_LABEL: Record<string, string> = {
  postgres: 'PostgreSQL',
  mysql: 'MySQL',
  mariadb: 'MariaDB',
  sqlite: 'SQLite',
  mongodb: 'MongoDB',
  redis: 'Redis',
}

const uniq = <T,>(xs: T[]) => [...new Set(xs)]

/**
 * @param active load the slower sources (scripts, env files, Docker, databases)
 *               — true while a search UI is open
 */
export function useSearchIndex(active: boolean): { items: SearchItem[]; loading: boolean } {
  const navigate = useNavigate()
  const { openBuild } = useBuildNavigation()
  const projects = useApp((s) => s.projects)
  const runtime = useApp((s) => s.runtime)
  const gitStatus = useApp((s) => s.gitStatus)
  const refreshProjects = useApp((s) => s.refreshProjects)
  const containers = useDocker((s) => s.containers)
  const images = useDocker((s) => s.images)
  const volumes = useDocker((s) => s.volumes)
  const networks = useDocker((s) => s.networks)
  const compose = useDocker((s) => s.compose)
  const dockerReady = useDocker((s) => s.ready)
  const hosts = useRemote((s) => s.hosts)
  const hostStatus = useRemote((s) => s.status)
  const sources = useData((s) => s.sources)
  const sourcesLoaded = useData((s) => s.sourcesLoaded)
  const extras = useSearchExtras()

  // fetch what isn't kept live elsewhere, once per open (and at most once a minute)
  useEffect(() => {
    if (!active) return
    void ensureSearchExtras(projects)
    if (!dockerReady) void useDocker.getState().refresh().catch(() => {})
    if (!sourcesLoaded) void useData.getState().loadSources().catch(() => {})
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [active])

  const items = useMemo<SearchItem[]>(() => {
    const out: SearchItem[] = [...staticItems()]
    const byId = new Map(projects.map((p) => [p.id, p]))
    const projName = (id?: string | null) => (id ? byId.get(id)?.name : undefined)

    // ---------------------------------------------------------- projects
    for (const p of projects) {
      const rt = runtime[p.id] ?? { status: 'stopped' as const }
      const git = gitStatus[p.id]
      const running = rt.status === 'running' || rt.status === 'starting'
      const ports = uniq([p.preferredPort, rt.port, p.defaultPort].filter((x): x is number => !!x))
      const flags = [rt.status as string]
      if (running) flags.push('running')
      if (git?.isRepo) flags.push(git.dirtyCount > 0 ? 'dirty' : 'clean')
      if (git && git.ahead > 0) flags.push('ahead')
      if (git && git.behind > 0) flags.push('behind')
      if (p.autoStart) flags.push('autostart')
      const facets = {
        port: ports,
        framework: uniq([p.framework, ...(p.frameworks ?? [])]),
        pm: p.packageManager,
        project: p.name,
        branch: git?.branch,
      }
      const crumbs = ['Projects', p.name]
      out.push({
        id: `project:${p.id}`,
        kind: 'project',
        title: p.name,
        subtitle: p.path,
        crumbs: ['Projects'],
        keywords: [
          ...(p.frameworks ?? []),
          p.packageManager,
          p.runCommand,
          p.buildCommand,
          p.localSlug,
          p.composeFile,
          git?.branch,
          git?.remoteUrl,
          git?.lastCommit?.subject,
        ]
          .filter(Boolean)
          .join(' '),
        icon: FolderOpen,
        framework: p.framework,
        to: `/projects/${p.id}`,
        projectId: p.id,
        flags,
        facets,
        badges: [
          ...(running ? [{ text: rt.port ? `running :${rt.port}` : 'running', tone: 'emerald' as const }] : rt.status === 'error' ? [{ text: 'error', tone: 'rose' as const }] : []),
          ...(git?.branch ? [{ text: git.dirtyCount ? `${git.branch} • ${git.dirtyCount}` : git.branch, tone: 'neutral' as const }] : []),
        ],
        boost: 12,
      })

      for (const t of PROJECT_TABS) {
        if (t.id === 'stack' && !p.composeFile) continue
        out.push({
          id: `ptab:${p.id}:${t.id}`,
          kind: 'section',
          title: t.title,
          crumbs,
          keywords: t.keywords,
          icon: t.icon,
          to: `/projects/${p.id}?tab=${t.id}`,
          projectId: p.id,
          // states (is:running…) stay on the project itself, so a filter lists things, not their tabs
          facets,
          badges: t.id === 'git' && git?.branch ? [{ text: git.branch, tone: 'neutral' }] : undefined,
          boost: -4,
        })
      }
      for (const f of PROJECT_SETTINGS) {
        const value =
          f.focus === 'Run command'
            ? p.runCommand
            : f.focus === 'Build command'
              ? p.buildCommand
              : f.focus === 'Preferred port'
                ? p.preferredPort && String(p.preferredPort)
                : f.focus === 'Node version'
                  ? p.nodeVersion
                  : f.focus === 'Domain slug'
                    ? p.localSlug
                    : f.focus.startsWith('Compose file')
                      ? p.composeFile
                      : f.focus === 'Pinned scripts'
                        ? p.pinnedScripts?.join(', ')
                        : undefined
        out.push({
          id: `pset:${p.id}:${f.title}`,
          kind: 'setting',
          title: f.title,
          subtitle: value || undefined,
          crumbs: [...crumbs, 'Settings'],
          keywords: f.keywords,
          icon: f.icon,
          to: withFocus(`/projects/${p.id}?tab=settings`, f.focus),
          projectId: p.id,
          facets,
          boost: -8,
        })
      }

      // actions
      const act = (key: string, title: string, icon: SearchItem['icon'], run: () => unknown, keywords = '', boost = 0) =>
        out.push({ id: `action:${key}:${p.id}`, kind: 'action', title, crumbs, keywords, icon, run, projectId: p.id, flags, facets, boost })
      const report = (label: string) => (res: { ok: boolean; error?: string } | undefined) => {
        if (res && !res.ok) notify('error', `${label} failed`, res.error)
      }
      if (running) {
        act('stop', `Stop ${p.name}`, Square, () => api.stopProject(p.id).then(report(`Stop ${p.name}`)), 'kill end dev server', 4)
        act('restart', `Restart ${p.name}`, RotateCcw, () => api.restartProject(p.id).then(report(`Restart ${p.name}`)), 'reload dev server', 3)
        if (rt.url) act('browser', `Open ${p.name} in browser`, ExternalLink, () => window.open(rt.url, '_blank'), `localhost url ${rt.url}`, 3)
      } else if (rt.status !== 'building') {
        act('start', `Start ${p.name}`, Play, () => api.startProject(p.id).then(report(`Start ${p.name}`)), 'run dev server launch', 4)
        act('build', `Build ${p.name}`, Hammer, () => api.buildProject(p.id).then(report(`Build ${p.name}`)), 'compile production build command')
        act('build-setup', `Build & Setup ${p.name}`, Package, () => void openBuild(p), 'installer package release export')
      }
      act('install', `Install dependencies of ${p.name}`, PackageOpen, () => api.installDeps(p.id).then(report(`Install ${p.name}`)), 'npm install pnpm install node_modules')
      act('folder', `Open folder of ${p.name}`, FolderOpen, () => api.openFolder(p.id), 'explorer reveal path')
      act('editor', `Open ${p.name} in editor`, SquareCode, () => api.openInEditor(p.id).then(report(`Open ${p.name} in editor`)), 'vscode cursor code')

      // scripts (package.json)
      for (const s of extras.scripts[p.id] ?? []) {
        out.push({
          id: `script:${p.id}:${s.name}`,
          kind: 'script',
          title: s.name,
          subtitle: s.command,
          crumbs: [...crumbs, 'Scripts'],
          keywords: 'npm script run',
          icon: Box,
          to: withFocus(`/projects/${p.id}?tab=scripts`, s.name),
          projectId: p.id,
          facets,
          flags: p.pinnedScripts?.includes(s.name) ? ['pinned'] : undefined,
          boost: -3,
        })
      }
      // .env files and the variable names in them
      for (const f of extras.envFiles[p.id] ?? []) {
        out.push({
          id: `envfile:${p.id}:${f.name}`,
          kind: 'envfile',
          title: f.name,
          crumbs: [...crumbs, '.env'],
          keywords: 'env file environment dotenv',
          icon: FileKey2,
          to: `/projects/${p.id}?tab=env`,
          projectId: p.id,
          facets,
          boost: -2,
        })
        for (const key of extras.envKeys[`${p.id}\u0000${f.name}`] ?? []) {
          out.push({
            id: `envkey:${p.id}:${f.name}:${key}`,
            kind: 'envkey',
            title: key,
            subtitle: f.name,
            crumbs: [...crumbs, '.env'],
            icon: KeyRound,
            to: withFocus(`/projects/${p.id}?tab=env`, key),
            projectId: p.id,
            facets,
            boost: -5,
          })
        }
      }
    }

    // ---------------------------------------------------------- Docker
    for (const c of containers) {
      const ports = c.ports.flatMap((b) => [b.hostPort, b.containerPort]).filter((x): x is number => !!x)
      const published = c.ports.filter((b) => b.hostPort).map((b) => `${b.hostPort}→${b.containerPort}`)
      out.push({
        id: `container:${c.id}`,
        kind: 'container',
        title: c.name,
        subtitle: c.image,
        crumbs: ['Containers', ...(c.composeProject ? [c.composeProject] : [])],
        keywords: [c.status, c.composeService, c.engine && ENGINE_LABEL[c.engine], ...c.networks, ...published].filter(Boolean).join(' '),
        icon: Container,
        to: `/containers/${c.id}`,
        flags: [c.state, ...(c.health ? [c.health] : []), ...(c.engine ? ['database'] : [])],
        facets: { port: ports, image: c.image, engine: c.engine ?? undefined, project: projName(compose.find((x) => x.name === c.composeProject)?.projectId) },
        badges: [
          { text: c.state, tone: c.state === 'running' ? 'emerald' : c.state === 'exited' || c.state === 'dead' ? 'rose' : 'amber' },
          ...(published.length ? [{ text: published.slice(0, 2).join(' '), tone: 'neutral' as const }] : []),
        ],
        boost: 3,
      })
      for (const t of CONTAINER_TABS) {
        out.push({
          id: `ctab:${c.id}:${t.id}`,
          kind: 'section',
          title: t.title,
          crumbs: ['Containers', c.name],
          keywords: t.keywords,
          icon: t.icon,
          to: `/containers/${c.id}?tab=${t.id}`,
          facets: { image: c.image },
          boost: -9,
        })
      }
    }
    for (const im of images) {
      const tag = im.repoTags[0] ?? im.id.replace(/^sha256:/, '').slice(0, 12)
      out.push({
        id: `image:${im.id}`,
        kind: 'image',
        title: tag,
        subtitle: im.repoTags.slice(1).join(', ') || undefined,
        crumbs: ['Containers', 'Images'],
        keywords: im.repoTags.join(' '),
        icon: Layers,
        to: withFocus('/containers?tab=images', tag),
        flags: [...(im.dangling ? ['dangling'] : []), im.containers > 0 ? 'used' : 'unused'],
        facets: { image: im.repoTags },
      })
    }
    for (const v of volumes) {
      out.push({
        id: `volume:${v.name}`,
        kind: 'volume',
        title: v.name,
        subtitle: v.usedBy.length ? `used by ${v.usedBy.join(', ')}` : 'unused',
        crumbs: ['Containers', 'Volumes'],
        keywords: `${v.driver} ${v.mountpoint}`,
        icon: HardDrive,
        to: withFocus('/containers?tab=volumes', v.name),
        flags: [v.usedBy.length ? 'used' : 'unused'],
      })
    }
    for (const n of networks) {
      out.push({
        id: `network:${n.id}`,
        kind: 'network',
        title: n.name,
        subtitle: [n.driver, n.subnet].filter(Boolean).join(' · '),
        crumbs: ['Containers', 'Networks'],
        keywords: `${n.scope} ${n.gateway ?? ''} ${n.containers.join(' ')}`,
        icon: Waypoints,
        to: withFocus('/containers?tab=networks', n.name),
      })
    }
    for (const cp of compose) {
      out.push({
        id: `compose:${cp.name}`,
        kind: 'compose',
        title: cp.name,
        subtitle: cp.status,
        crumbs: ['Containers', 'Compose'],
        keywords: cp.configFiles.join(' '),
        icon: Workflow,
        to: withFocus('/containers?tab=compose', cp.name),
        flags: [/running/.test(cp.status) ? 'running' : 'stopped'],
        facets: { project: projName(cp.projectId) },
        projectId: cp.projectId ?? undefined,
      })
    }

    // ---------------------------------------------------------- SSH servers
    for (const h of hosts) {
      const st = hostStatus[h.id]?.state ?? 'disconnected'
      const to = `/servers/${encodeURIComponent(h.id)}`
      out.push({
        id: `server:${h.id}`,
        kind: 'server',
        title: h.name,
        subtitle: `${h.user}@${h.host}${h.port !== 22 ? `:${h.port}` : ''}`,
        crumbs: ['Servers'],
        keywords: 'ssh remote vps host',
        icon: Server,
        to,
        flags: [st, ...(st === 'connected' ? ['running'] : [])],
        facets: { port: [h.port] },
        badges: [{ text: st, tone: st === 'connected' ? 'emerald' : st === 'error' ? 'rose' : st === 'connecting' ? 'amber' : 'neutral' }],
        boost: 3,
      })
      for (const t of SERVER_TABS) {
        out.push({ id: `stab:${h.id}:${t.id}`, kind: 'section', title: t.title, crumbs: ['Servers', h.name], keywords: t.keywords, icon: t.icon, to: `${to}?tab=${t.id}`, boost: -9 })
      }
    }

    // ---------------------------------------------------------- databases
    for (const s of sources) {
      out.push({
        id: `source:${s.id}`,
        kind: 'datasource',
        title: s.name,
        subtitle: [ENGINE_LABEL[s.engine] ?? s.engine, s.host && `${s.host}${s.port ? `:${s.port}` : ''}`, s.database].filter(Boolean).join(' · '),
        crumbs: ['Data Explorer', s.origin],
        keywords: [s.engine, s.containerName, s.serviceName, s.image, s.filePath, s.user, s.version].filter(Boolean).join(' '),
        icon: DatabaseZap,
        to: `/data?source=${encodeURIComponent(s.id)}`,
        flags: [s.status, ...(s.readOnly ? ['readonly'] : [])],
        facets: { port: s.port ? [s.port] : [], engine: s.engine, project: s.projectIds.map((id) => projName(id)).filter((x): x is string => !!x) },
        badges: [{ text: s.status, tone: s.status === 'running' ? 'emerald' : 'neutral' }],
        boost: 2,
      })
    }
    for (const c of extras.connections) {
      out.push({
        id: `connection:${c.id}`,
        kind: 'connection',
        title: c.name,
        subtitle: `${c.kind} · ${c.user}@${c.host}:${c.port}/${c.database}`,
        crumbs: ['DB Connections', ...(projName(c.projectId) ? [projName(c.projectId)!] : [])],
        keywords: `${c.envVarName} ${c.envFile} database credentials`,
        icon: Plug,
        to: `/connections?id=${encodeURIComponent(c.id)}`,
        projectId: c.projectId,
        facets: { port: [c.port], engine: c.kind, project: projName(c.projectId) },
        badges: c.lastTest ? [{ text: c.lastTest.ok ? 'tested ok' : 'test failed', tone: c.lastTest.ok ? 'emerald' : 'rose' }] : undefined,
        boost: 2,
      })
    }

    // ---------------------------------------------------------- global actions
    const g = (id: string, title: string, icon: SearchItem['icon'], run: () => unknown, keywords = '') =>
      out.push({ id: `action:${id}`, kind: 'action', title, keywords, icon, run, crumbs: ['DevFlow'] })
    g('start-all', 'Start all projects', Play, () => api.startManyProjects(projects.map((p) => p.id)), 'run every dev server')
    g('stop-all', 'Stop all projects', Square, () => api.stopAllProjects(), 'kill every dev server')
    g('new-project', 'New project', Plus, () => navigate('/new'), 'create scaffold template')
    g('import-project', 'Import a project folder', Import, () => api.importProject().then(() => refreshProjects()), 'add existing folder')
    g('refresh-projects', 'Refresh projects', RefreshCw, () => refreshProjects(), 'reload list')
    g('scan-projects', 'Scan for projects', FolderPlus, () => navigate('/projects'), 'find import many folders')
    g('refresh-docker', 'Refresh Docker', RefreshCw, () => useDocker.getState().refresh(), 'containers images volumes reload')
    g('rescan-data', 'Rescan databases', DatabaseZap, () => useData.getState().loadSources({ rescan: true }), 'discover sources postgres mysql redis')
    g('check-updates', 'Check for updates', RefreshCw, () => navigate(withFocus('/account', 'App Updates')), 'version release')
    g('network-control', 'Open network control', NetworkIcon, () => navigate('/network'), 'firewall')
    g('export-backup', 'Export backup', Download, () => api.exportBackup({ includePasswords: false }), 'save settings projects connections')
    g('shortcuts', 'Show keyboard shortcuts', Keyboard, () => openShortcutHelp(), 'hotkeys help')
    for (const s of SHORTCUT_ITEMS) {
      out.push({ id: `shortcut:${s.title}`, kind: 'action', title: s.title, subtitle: s.keys, crumbs: ['Keyboard shortcuts'], keywords: `${s.keywords} shortcut hotkey`, icon: Keyboard, run: () => openShortcutHelp(), boost: -6 })
    }

    // ---------------------------------------------------------- appearance
    const mode = getThemeChoice().mode
    for (const t of themeIds()) {
      out.push({ id: `theme:${t.id}`, kind: 'theme', title: `Theme: ${t.name}`, crumbs: ['Appearance'], keywords: 'color accent theme', icon: Palette, run: () => setThemeChoice({ theme: t.id }) })
    }
    const modes = [
      { id: 'light' as const, title: 'Switch to light mode', icon: Sun },
      { id: 'dark' as const, title: 'Switch to dark mode', icon: Moon },
      { id: 'system' as const, title: 'Follow system color mode', icon: Monitor },
    ]
    for (const m of modes) {
      if (m.id === mode) continue
      out.push({ id: `mode:${m.id}`, kind: 'theme', title: m.title, crumbs: ['Appearance'], keywords: 'color mode theme', icon: m.icon, run: () => setThemeChoice({ mode: m.id }) })
    }
    return out
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [projects, runtime, gitStatus, containers, images, volumes, networks, compose, hosts, hostStatus, sources, extras.scripts, extras.envFiles, extras.envKeys, extras.connections])

  return { items, loading: extras.loading }
}

export type { Project }
