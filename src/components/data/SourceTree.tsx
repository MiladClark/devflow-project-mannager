/**
 * Explorer source tree: every discovered source grouped by origin, expanding
 * lazily into databases → schemas → tables / views / collections / keyspaces.
 * Roving keyboard focus (↑↓←→ Enter), context menus, search across loaded
 * objects, system-database toggle, rescan and "Add SQLite file".
 */
import { Fragment, memo, useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import { useNavigate } from 'react-router-dom'
import {
  AlertTriangle,
  ChevronRight,
  Container,
  Copy,
  Database,
  Download,
  Eye,
  EyeOff,
  FilePlus2,
  FileJson,
  FolderKanban,
  FolderOpen,
  KeyRound,
  Layers,
  Loader2,
  Lock,
  LockOpen,
  MoreHorizontal,
  Play,
  Plug,
  Plus,
  RefreshCw,
  Server,
  SquareTerminal,
  Table2,
  TableProperties,
  Unplug,
  Eraser,
  ScrollText,
  Code2,
  Settings2,
  Trash2,
  Power,
} from 'lucide-react'
import { api } from '../../lib/ipc'
import { useApp } from '../../state/store'
import { notify } from '../../state/notifications'
import { confirmAction } from '../../state/confirm'
import { errMsg, nodeKey, dbKey, useData } from '../../state/data'
import { engineMeta, fmtBytes, fmtCompact, qualifiedName } from '../../lib/data-format'
import type { DataSource, DbInfo, DbObject, ObjectKind, SchemaNode, SourceOrigin } from '../../shared/data'
import { EngineGlyph } from './EngineLogo'
import { useRemote } from '../../state/remote'
import type { HostConnState, RemoteHost } from '../../shared/remote'
import { EnvBadge, StateDot } from '../servers/bits'
import { IconBtn, SearchInput, copyText, flash, useContextMenu, type MenuItemDef } from './ui'
import { connectionUri, forgetCredentials, newQuery, openObject, openServer, openShell, selectSql, setReadOnly, shellName, showContainer, startSource } from './actions'
import { CreateDatabaseDialog, DropDatabaseDialog } from './AdminDialogs'

// ---------------------------------------------------------------- model

type Node =
  | { t: 'group'; key: string; gkey: string; label: string; count: number; host?: RemoteHost; hostState?: HostConnState }
  | { t: 'source'; key: string; src: DataSource; depth: number }
  | { t: 'db'; key: string; src: DataSource; db: DbInfo; depth: number }
  | { t: 'schema'; key: string; src: DataSource; db: string; schema: SchemaNode; depth: number }
  | { t: 'folder'; key: string; src: DataSource; db: string; schema: string; kind: ObjectKind; count: number; depth: number }
  | { t: 'object'; key: string; src: DataSource; db: string; obj: DbObject; depth: number }
  | { t: 'note'; key: string; depth: number; tone: 'loading' | 'error' | 'empty' | 'info'; text: string; action?: { label: string; run: () => void } }

const GROUPS: { origin: Exclude<SourceOrigin, 'remote'>; label: string }[] = [
  { origin: 'docker', label: 'Docker' },
  { origin: 'service', label: 'Local services' },
  { origin: 'connection', label: 'Connections' },
  { origin: 'file', label: 'SQLite files' },
]

const KIND_LABEL: Record<ObjectKind, string> = {
  table: 'Tables',
  view: 'Views',
  'materialized-view': 'Materialized views',
  collection: 'Collections',
  keyspace: 'Keyspaces',
}

const KIND_ICON: Record<ObjectKind, typeof Table2> = {
  table: Table2,
  view: Eye,
  'materialized-view': Layers,
  collection: FileJson,
  keyspace: KeyRound,
}

const SYSTEM_SCHEMA = /^(pg_|information_schema$)/

/** sources whose restored expansion already triggered a quiet load (per app session) */
const autoLoaded = new Set<string>()

function hasSchemaLevel(src: DataSource, schemas: SchemaNode[]): boolean {
  if (src.engine === 'mysql' || src.engine === 'mariadb' || src.engine === 'sqlite' || src.engine === 'mongodb' || src.engine === 'redis') return false
  return !(schemas.length === 1 && schemas[0].name === '')
}

// ---------------------------------------------------------------- component

export const SourceTree = memo(function SourceTree({ onReveal }: { onReveal?: (key: string) => void }) {
  const navigate = useNavigate()
  const projects = useApp((s) => s.projects)
  const sources = useData((s) => s.sources)
  const loaded = useData((s) => s.sourcesLoaded)
  const sourcesError = useData((s) => s.sourcesError)
  const rescanning = useData((s) => s.rescanning)
  const conn = useData((s) => s.conn)
  const dbs = useData((s) => s.dbs)
  const schemas = useData((s) => s.schemas)
  const expanded = useData((s) => s.expanded)
  const showSystem = useData((s) => s.showSystem)
  const selected = useData((s) => s.selected)
  const reveal = useData((s) => s.reveal)
  const tabs = useData((s) => s.tabs)
  const activeTab = useData((s) => s.active)
  const remoteHosts = useRemote((s) => s.hosts)
  const remoteStatus = useRemote((s) => s.status)
  const hostFilter = useData((s) => s.hostFilter)
  const [query, setQuery] = useState('')
  const [collapsedGroups, setCollapsedGroups] = useState<Record<string, boolean>>({})
  const [createDbFor, setCreateDbFor] = useState<DataSource | null>(null)
  const [dropDb, setDropDb] = useState<{ src: DataSource; name: string } | null>(null)
  const [adding, setAdding] = useState(false)
  const listRef = useRef<HTMLDivElement>(null)
  const ctx = useContextMenu()
  const st = useData.getState

  const q = query.trim().toLowerCase()

  // tables open in tabs get a dot in the tree
  const openObjects = useMemo(() => {
    const set = new Set<string>()
    for (const t of tabs) {
      if (t.kind === 'table') set.add(`o|${t.sourceId}|${t.database}|${t.schema ?? ''}|${t.object}`)
      if (t.kind === 'mongo') set.add(`o|${t.sourceId}|${t.database}||${t.collection}`)
    }
    return set
  }, [tabs])
  const activeKey = useMemo(() => {
    const t = tabs.find((x) => x.id === activeTab)
    if (!t) return null
    if (t.kind === 'table') return `o|${t.sourceId}|${t.database}|${t.schema ?? ''}|${t.object}`
    if (t.kind === 'mongo') return `o|${t.sourceId}|${t.database}||${t.collection}`
    if (t.kind === 'redis') return nodeKey.db(t.sourceId, `db${t.db}`)
    if (t.kind === 'server') return nodeKey.source(t.sourceId)
    return null
  }, [tabs, activeTab])

  const nodes = useMemo(() => {
    const out: Node[] = []
    const matches = (s: string) => !q || s.toLowerCase().includes(q)
    const specs: { gkey: string; label: string; match: (s: DataSource) => boolean; host?: RemoteHost }[] = [
      ...GROUPS.map((g) => ({ gkey: g.origin as string, label: g.label, match: (s: DataSource) => s.origin === g.origin })),
      // databases on SSH servers, one group per server
      ...remoteHosts.map((h) => ({ gkey: `remote:${h.id}`, label: h.name, host: h, match: (s: DataSource) => s.origin === 'remote' && s.hostId === h.id })),
      { gkey: 'remote', label: 'Remote', match: (s: DataSource) => s.origin === 'remote' && !remoteHosts.some((h) => h.id === s.hostId) },
    ]
    for (const g of hostFilter ? specs.filter((x) => x.host?.id === hostFilter) : specs) {
      const list = sources.filter(g.match)
      if (!list.length) continue
      const groupNodes: Node[] = []
      const hostState = g.host ? (remoteStatus[g.host.id]?.state ?? 'disconnected') : undefined
      const hostDown = !!g.host && hostState !== 'connected'
      if (g.host && hostDown && !q) {
        const h = g.host
        groupNodes.push({
          t: 'note',
          key: `g|${g.gkey}|conn`,
          depth: 0,
          tone: hostState === 'error' ? 'error' : 'info',
          text: hostState === 'connecting' ? 'Connecting over SSH…' : hostState === 'error' ? (remoteStatus[h.id]?.error ?? 'Connection failed') : 'Server not connected',
          action: hostState === 'connecting' ? undefined : { label: 'Connect server', run: () => void connectServer(h.id) },
        })
      }
      for (const src of list) {
        const sk = nodeKey.source(src.id)
        const srcMatch = matches(src.name) || matches(src.containerName ?? '') || matches(src.image ?? '') || matches(engineMeta(src.engine).label)
        const children: Node[] = []
        const open = !!expanded[sk] || (!!q && !srcMatch)
        if (open || q) {
          const c = conn[src.id]
          const d = dbs[src.id]
          if (!expanded[sk] && !q) {
            // collapsed
          } else if (hostDown && !d?.data) {
            children.push({ t: 'note', key: `${sk}|host`, depth: 1, tone: 'info', text: 'Connect the server to browse' })
          } else if (c?.status === 'connecting' && !d?.data) {
            children.push({ t: 'note', key: `${sk}|conn`, depth: 1, tone: 'loading', text: 'Connecting…' })
          } else if (c?.status === 'auth' && !d?.data) {
            children.push({ t: 'note', key: `${sk}|auth`, depth: 1, tone: 'info', text: 'Credentials required', action: { label: 'Sign in', run: () => void st().loadDatabases(src.id, true) } })
          } else if ((c?.status === 'error' || d?.error) && !d?.data) {
            children.push({
              t: 'note',
              key: `${sk}|err`,
              depth: 1,
              tone: 'error',
              text: d?.error ?? c?.error ?? 'Could not connect',
              action: src.canStart
                ? {
                    label: 'Start',
                    run: () =>
                      void startSource(src).then((ok) => {
                        if (ok) void retry(src)
                      }),
                  }
                : { label: 'Retry', run: () => void retry(src) },
            })
          } else if (d?.loading && !d.data) {
            children.push({ t: 'note', key: `${sk}|ld`, depth: 1, tone: 'loading', text: 'Loading databases…' })
          } else if (!d?.data) {
            // expanded but nothing loaded (restored after a reload, or disconnected) — never an empty open node
            if (expanded[sk])
              children.push(
                src.status === 'stopped'
                  ? {
                      t: 'note',
                      key: `${sk}|stopped`,
                      depth: 1,
                      tone: 'info',
                      text: 'Not running',
                      action: src.canStart ? { label: 'Start', run: () => void startSource(src).then((ok) => ok && void retry(src)) } : undefined,
                    }
                  : {
                      t: 'note',
                      key: `${sk}|idle`,
                      depth: 1,
                      tone: 'info',
                      text: c?.status === 'connected' ? 'Databases not loaded' : 'Not connected',
                      action: { label: c?.status === 'connected' ? 'Load' : 'Connect', run: () => void st().loadDatabases(src.id) },
                    },
              )
          } else {
            const visible = d.data.filter((x) => showSystem || !x.isSystem)
            const hidden = d.data.length - visible.length
            for (const db of visible) {
              const dk = nodeKey.db(src.id, db.name)
              const dbChildren: Node[] = []
              const redisDb = src.engine === 'redis'
              const sch = schemas[dbKey(src.id, db.name)]
              const dbOpen = !redisDb && (!!expanded[dk] || (!!q && !!sch?.data))
              if (dbOpen) {
                if (sch?.loading && !sch.data) dbChildren.push({ t: 'note', key: `${dk}|ld`, depth: 2, tone: 'loading', text: 'Loading objects…' })
                else if (sch?.error && !sch.data) dbChildren.push({ t: 'note', key: `${dk}|err`, depth: 2, tone: 'error', text: sch.error, action: { label: 'Retry', run: () => void st().loadSchema(src.id, db.name, true) } })
                else if (sch?.data) {
                  const schemaLevel = hasSchemaLevel(src, sch.data)
                  const list2 = schemaLevel ? sch.data.filter((s) => showSystem || !SYSTEM_SCHEMA.test(s.name)) : [{ name: '', objects: sch.data.flatMap((s) => s.objects) }]
                  for (const s of list2) {
                    const ck = nodeKey.schema(src.id, db.name, s.name)
                    const objs = s.objects.filter((o) => matches(o.name))
                    const sOpen = !schemaLevel || !!expanded[ck] || (!!q && objs.length > 0)
                    const depth = schemaLevel ? 3 : 2
                    const objNodes: Node[] = []
                    if (sOpen) {
                      const kinds = [...new Set(objs.map((o) => o.kind))]
                      const folder = kinds.length > 1
                      for (const kind of (['table', 'view', 'materialized-view', 'collection', 'keyspace'] as ObjectKind[]).filter((k) => kinds.includes(k))) {
                        const ofKind = objs.filter((o) => o.kind === kind)
                        const fk = nodeKey.folder(src.id, db.name, s.name, kind)
                        const fOpen = !folder || (expanded[fk] ?? kind === 'table') || !!q
                        if (folder) objNodes.push({ t: 'folder', key: fk, src, db: db.name, schema: s.name, kind, count: ofKind.length, depth })
                        if (fOpen)
                          for (const o of ofKind) objNodes.push({ t: 'object', key: `o|${src.id}|${db.name}|${o.schema ?? ''}|${o.name}`, src, db: db.name, obj: o, depth: depth + (folder ? 1 : 0) })
                      }
                      if (!objs.length && !q) objNodes.push({ t: 'note', key: `${ck}|empty`, depth, tone: 'empty', text: src.engine === 'mongodb' ? 'No collections' : 'No tables or views' })
                    }
                    if (schemaLevel) {
                      if (q && !objs.length && !matches(s.name)) continue
                      dbChildren.push({ t: 'schema', key: ck, src, db: db.name, schema: s, depth: 2 })
                    }
                    dbChildren.push(...objNodes)
                  }
                  if (!list2.length) dbChildren.push({ t: 'note', key: `${dk}|empty`, depth: 2, tone: 'empty', text: 'Empty database' })
                }
              }
              if (q && !matches(db.name) && !dbChildren.some((n) => n.t === 'object')) continue
              children.push({ t: 'db', key: dk, src, db, depth: 1 }, ...dbChildren)
            }
            if (hidden > 0 && !q)
              children.push({ t: 'note', key: `${sk}|sys`, depth: 1, tone: 'info', text: `${hidden} system database${hidden > 1 ? 's' : ''} hidden`, action: { label: 'Show', run: () => st().setShowSystem(true) } })
            if (!d.data.length) children.push({ t: 'note', key: `${sk}|none`, depth: 1, tone: 'empty', text: 'No databases' })
          }
        }
        if (q && !srcMatch && !children.some((n) => n.t === 'object' || n.t === 'db')) continue
        groupNodes.push({ t: 'source', key: sk, src, depth: 0 }, ...(expanded[sk] || q ? children : []))
      }
      if (!groupNodes.length) continue
      out.push({ t: 'group', key: `g|${g.gkey}`, gkey: g.gkey, label: g.label, count: list.length, host: g.host, hostState })
      if (!collapsedGroups[g.gkey] || q) out.push(...groupNodes)
    }
    return out
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [sources, conn, dbs, schemas, expanded, showSystem, q, collapsedGroups, remoteHosts, remoteStatus, hostFilter])

  // focusable keys in order (groups included)
  const keys = nodes.filter((n) => n.t !== 'note').map((n) => n.key)
  // roving tabindex: the selected row, else the first one — the tree must always be reachable with Tab
  const tabStop = selected && keys.includes(selected) ? selected : (keys[0] ?? null)

  // sources left expanded (restored after a reload) load their databases quietly, once per session —
  // no credentials dialog (the row offers "Sign in"), nothing for stopped sources or unconnected servers
  useEffect(() => {
    for (const src of sources) {
      if (!expanded[nodeKey.source(src.id)] || autoLoaded.has(src.id) || src.status === 'stopped') continue
      if (src.hostId && remoteStatus[src.hostId]?.state !== 'connected') continue
      autoLoaded.add(src.id)
      if (!st().dbs[src.id]) void st().loadDatabases(src.id, false, { interactive: false })
    }
  }, [sources, expanded, remoteStatus, st])

  useEffect(() => {
    if (!reveal) return
    const t = setTimeout(() => {
      const el = listRef.current?.querySelector<HTMLElement>(`[data-key="${CSS.escape(reveal)}"]`)
      if (el) {
        el.scrollIntoView({ block: 'center' })
        el.focus({ preventScroll: true })
        st().setReveal(null)
        onReveal?.(reveal)
      }
    }, 60)
    return () => clearTimeout(t)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [reveal, nodes])

  function focusKey(k: string) {
    st().select(k)
    const el = listRef.current?.querySelector<HTMLElement>(`[data-key="${CSS.escape(k)}"]`)
    el?.focus({ preventScroll: false })
    el?.scrollIntoView({ block: 'nearest' })
  }

  /** connect the SSH server, then reload its sources (status becomes running) */
  async function connectServer(hostId: string) {
    if (await useRemote.getState().connect(hostId)) {
      await st().loadSources()
      for (const s of st().sources.filter((x) => x.hostId === hostId && expanded[nodeKey.source(x.id)])) void retry(s)
    }
  }

  async function retry(src: DataSource) {
    st().invalidate(src.id)
    useData.setState((s) => ({ conn: { ...s.conn, [src.id]: { status: 'idle' } } }))
    await st().loadDatabases(src.id, true)
  }

  function toggleSource(src: DataSource, open?: boolean) {
    const k = nodeKey.source(src.id)
    const next = open ?? !expanded[k]
    st().setExpanded(k, next)
    if (next) void st().loadDatabases(src.id)
  }

  function toggleDb(src: DataSource, db: DbInfo, open?: boolean) {
    if (src.engine === 'redis') {
      st().openTab({ kind: 'redis', sourceId: src.id, db: Number(db.name.replace(/\D/g, '')) || 0 })
      return
    }
    const k = nodeKey.db(src.id, db.name)
    const next = open ?? !expanded[k]
    st().setExpanded(k, next)
    if (next) {
      void st()
        .loadSchema(src.id, db.name)
        .then((sch) => {
          // reveal the default schema right away (public / dbo)
          if (sch && hasSchemaLevel(src, sch)) {
            const def = sch.find((s) => s.name === 'public') ?? sch.find((s) => !SYSTEM_SCHEMA.test(s.name))
            if (def) st().setExpanded(nodeKey.schema(src.id, db.name, def.name), true)
          }
        })
    }
  }

  function activate(n: Node, preview: boolean) {
    switch (n.t) {
      case 'group':
        setCollapsedGroups((g) => ({ ...g, [n.gkey]: !g[n.gkey] }))
        break
      case 'source':
        toggleSource(n.src)
        break
      case 'db':
        toggleDb(n.src, n.db)
        break
      case 'schema':
        st().setExpanded(n.key, !expanded[n.key])
        break
      case 'folder':
        st().setExpanded(n.key, !(expanded[n.key] ?? n.kind === 'table'))
        break
      case 'object':
        openObject(n.src, n.db, n.obj, { preview })
        break
    }
  }

  function isOpen(n: Node): boolean {
    if (n.t === 'group') return !collapsedGroups[n.gkey]
    if (n.t === 'folder') return expanded[n.key] ?? n.kind === 'table'
    if (n.t === 'db' && n.src.engine === 'redis') return false
    return !!expanded[n.key]
  }

  function onKeyDown(e: React.KeyboardEvent) {
    const cur = selected && keys.includes(selected) ? selected : null
    const i = cur ? keys.indexOf(cur) : -1
    const node = cur ? nodes.find((n) => n.key === cur) : undefined
    const expandable = node && node.t !== 'object' && !(node.t === 'db' && node.src.engine === 'redis')
    switch (e.key) {
      case 'ArrowDown':
        e.preventDefault()
        focusKey(keys[Math.min(keys.length - 1, i + 1)] ?? keys[0])
        break
      case 'ArrowUp':
        e.preventDefault()
        focusKey(keys[Math.max(0, i - 1)] ?? keys[0])
        break
      case 'Home':
        e.preventDefault()
        if (keys[0]) focusKey(keys[0])
        break
      case 'End':
        e.preventDefault()
        if (keys.length) focusKey(keys[keys.length - 1])
        break
      case 'ArrowRight':
        if (!node) return
        e.preventDefault()
        if (expandable && !isOpen(node)) activate(node, true)
        else if (i < keys.length - 1) focusKey(keys[i + 1])
        break
      case 'ArrowLeft': {
        if (!node) return
        e.preventDefault()
        if (expandable && isOpen(node)) {
          activate(node, true)
          return
        }
        // to parent: the nearest previous node with a smaller depth
        const depth = 'depth' in node ? node.depth : -1
        const idx = nodes.indexOf(node)
        for (let j = idx - 1; j >= 0; j--) {
          const p = nodes[j]
          if (p.t === 'note') continue
          if (p.t === 'group' || ('depth' in p && p.depth < depth)) {
            focusKey(p.key)
            break
          }
        }
        break
      }
      case 'Enter':
        if (!node) return
        e.preventDefault()
        if (node.t === 'object') openObject(node.src, node.db, node.obj, { preview: false })
        else if (node.t === 'source' && e.ctrlKey) openServer(node.src)
        else activate(node, false)
        break
      case 'ContextMenu':
      case 'F10':
        if (!node || (e.key === 'F10' && !e.shiftKey)) return
        e.preventDefault()
        {
          const el = listRef.current?.querySelector<HTMLElement>(`[data-key="${CSS.escape(node.key)}"]`)
          const r = el?.getBoundingClientRect()
          openMenu({ clientX: (r?.left ?? 0) + 40, clientY: (r?.bottom ?? 0) - 4, preventDefault: () => {} }, node)
        }
        break
    }
  }

  // ------------------------------------------------------------ menus

  /** a read-only SSH server makes all of its databases read-only, whatever the source flag says */
  const hostReadOnly = (src: DataSource) => !!src.hostId && !!remoteHosts.find((h) => h.id === src.hostId)?.readOnly
  const isReadOnly = (src: DataSource) => src.readOnly || hostReadOnly(src)

  function sourceMenu(src: DataSource): MenuItemDef[] {
    const c = conn[src.id]
    const connectedNow = c?.status === 'connected'
    const sql = engineMeta(src.engine).sql
    const ro = isReadOnly(src)
    const items: MenuItemDef[] = []
    if (src.status === 'stopped' && src.canStart)
      items.push({ label: src.origin === 'docker' ? 'Start container' : 'Start service', icon: <Play size={13} />, onSelect: () => void startSource(src).then((ok) => ok && toggleSource(src, true)) })
    items.push(
      connectedNow
        ? { label: 'Disconnect', icon: <Unplug size={13} />, onSelect: () => void st().disconnect(src.id) }
        : { label: 'Connect', icon: <Plug size={13} />, disabled: src.status === 'stopped', onSelect: () => toggleSource(src, true) },
      { label: 'Server overview', icon: <Server size={13} />, hint: 'Ctrl+Enter', onSelect: () => openServer(src) },
    )
    if (sql) items.push({ label: 'New query', icon: <Code2 size={13} />, disabled: src.status === 'stopped', onSelect: () => void newQuery(src) })
    if (src.engine === 'redis') items.push({ label: 'Browse keys (db0)', icon: <KeyRound size={13} />, disabled: src.status === 'stopped', onSelect: () => st().openTab({ kind: 'redis', sourceId: src.id, db: 0 }) })
    items.push({ label: `Open ${shellName(src)} shell`, icon: <SquareTerminal size={13} />, disabled: src.status === 'stopped', onSelect: () => void openShell(src, null) })
    items.push({ separator: true })
    items.push({ label: 'Refresh', icon: <RefreshCw size={13} />, onSelect: () => void retry(src).then(() => toggleSource(src, true)) })
    if (sql && src.status !== 'stopped') items.push({ label: 'New database…', icon: <Plus size={13} />, disabled: ro, title: ro ? 'Read-only source' : undefined, onSelect: () => setCreateDbFor(src) })
    items.push(
      hostReadOnly(src)
        ? { label: 'Read-only (server)', icon: <Lock size={13} />, checked: true, disabled: true, title: 'The SSH server is read-only — change it in Servers' }
        : { label: 'Read-only', icon: src.readOnly ? <Lock size={13} /> : <LockOpen size={13} />, checked: src.readOnly, onSelect: () => void setReadOnly(src, !src.readOnly) },
    )
    if ((src.origin === 'service' || src.origin === 'connection') && src.hasPassword)
      items.push({
        label: 'Forget saved credentials',
        icon: <Eraser size={13} />,
        onSelect: async () => {
          const ok = await confirmAction({ title: 'Forget credentials?', message: `DevFlow will ask for the password of ${src.name} next time you connect.`, confirmLabel: 'Forget', variant: 'warning' })
          if (ok) void forgetCredentials(src)
        },
      })
    if (src.origin === 'service' && src.status === 'running' && src.serviceName)
      items.push({
        label: 'Stop service',
        icon: <Power size={13} />,
        danger: true,
        onSelect: async () => {
          const ok = await confirmAction({ title: `Stop ${src.serviceName}?`, message: 'Apps using this database lose their connection until you start it again.', confirmLabel: 'Stop service', variant: 'warning' })
          if (!ok) return
          const res = await api.dbServiceAction(src.serviceName as string, 'stop').catch((e: unknown) => ({ ok: false, error: errMsg(e) }))
          if (!res.ok) notify('error', `Could not stop ${src.serviceName}`, res.error)
          else {
            notify('success', `${src.serviceName} stopped`)
            void st().disconnect(src.id)
          }
          void st().loadSources()
        },
      })
    items.push({ separator: true })
    items.push({ label: 'Copy connection URI', icon: <Copy size={13} />, title: 'Without the password', onSelect: () => void copyText(connectionUri(src), 'Connection URI copied') })
    if (src.origin === 'docker' && src.containerId) items.push({ label: 'Show container', icon: <Container size={13} />, onSelect: () => void showContainer(src, navigate) })
    if (src.origin === 'remote' && src.hostId) {
      const hid = src.hostId
      if (remoteStatus[hid]?.state !== 'connected') items.unshift({ label: 'Connect server', icon: <Plug size={13} />, onSelect: () => void connectServer(hid) }, { separator: true })
      items.push({ label: 'Show server', icon: <Server size={13} />, onSelect: () => navigate(`/servers/${encodeURIComponent(hid)}`) })
    }
    if (src.origin === 'connection') items.push({ label: 'Edit connection', icon: <Settings2 size={13} />, onSelect: () => navigate(`/connections?id=${encodeURIComponent(src.connectionId ?? '')}`) })
    for (const pid of src.projectIds.slice(0, 3)) {
      const p = projects.find((x) => x.id === pid)
      if (p) items.push({ label: `Open project ${p.name}`, icon: <FolderKanban size={13} />, onSelect: () => navigate(`/projects/${p.id}`) })
    }
    return items
  }

  function dbMenu(src: DataSource, db: DbInfo): MenuItemDef[] {
    const sql = engineMeta(src.engine).sql
    const items: MenuItemDef[] = []
    if (src.engine === 'redis') items.push({ label: 'Browse keys', icon: <KeyRound size={13} />, onSelect: () => toggleDb(src, db) })
    else items.push({ label: expanded[nodeKey.db(src.id, db.name)] ? 'Collapse' : 'Expand', icon: <ChevronRight size={13} />, onSelect: () => toggleDb(src, db) })
    if (sql) items.push({ label: 'New query', icon: <Code2 size={13} />, onSelect: () => void newQuery(src, db.name) })
    items.push({ label: `Open ${shellName(src)} here`, icon: <SquareTerminal size={13} />, onSelect: () => void openShell(src, db.name) })
    if (src.engine !== 'redis') items.push({ label: 'Refresh', icon: <RefreshCw size={13} />, onSelect: () => void st().loadSchema(src.id, db.name, true) })
    items.push({ label: 'Copy name', icon: <Copy size={13} />, onSelect: () => void copyText(db.name, 'Name copied') })
    if (sql) {
      items.push({ separator: true })
      items.push({
        label: 'Drop database…',
        icon: <Trash2 size={13} />,
        danger: true,
        disabled: isReadOnly(src) || db.isSystem,
        title: isReadOnly(src) ? 'Read-only source' : db.isSystem ? 'System database' : undefined,
        onSelect: () => setDropDb({ src, name: db.name }),
      })
    }
    return items
  }

  function objectMenu(src: DataSource, dbName: string, obj: DbObject): MenuItemDef[] {
    if (obj.kind === 'collection' || obj.kind === 'keyspace') {
      return [
        { label: 'Open', icon: <FolderOpen size={13} />, onSelect: () => openObject(src, dbName, obj) },
        { label: 'Copy name', icon: <Copy size={13} />, onSelect: () => void copyText(obj.name, 'Name copied') },
      ]
    }
    const qn = qualifiedName(src.engine, obj.schema, obj.name)
    const exportAs = (format: 'csv' | 'json' | 'sql') => async () => {
      flash(`Exporting ${obj.name}…`)
      try {
        const res = await api.dataExport(src.id, dbName, obj.schema, obj.name, format)
        if (res.ok) notify('success', `Exported ${obj.name}`, `${res.rows != null ? `${res.rows.toLocaleString()} rows → ` : ''}${res.path ?? ''}`)
        else if (res.error) notify('error', `Export of ${obj.name} failed`, res.error)
      } catch (e) {
        notify('error', `Export of ${obj.name} failed`, errMsg(e))
      }
    }
    return [
      { label: 'Open data', icon: <TableProperties size={13} />, hint: 'Enter', onSelect: () => openObject(src, dbName, obj) },
      { label: 'Structure', icon: <ScrollText size={13} />, onSelect: () => openObject(src, dbName, obj, { sub: 'structure' }) },
      { label: 'DDL', icon: <Code2 size={13} />, onSelect: () => openObject(src, dbName, obj, { sub: 'ddl' }) },
      { label: 'Query this table', icon: <Code2 size={13} />, onSelect: () => void newQuery(src, dbName, selectSql(src, obj)) },
      { separator: true },
      { label: 'Export as CSV', icon: <Download size={13} />, onSelect: exportAs('csv') },
      { label: 'Export as JSON', icon: <Download size={13} />, onSelect: exportAs('json') },
      { label: 'Export as SQL', icon: <Download size={13} />, onSelect: exportAs('sql') },
      { separator: true },
      { label: 'Copy name', icon: <Copy size={13} />, onSelect: () => void copyText(obj.name, 'Name copied') },
      { label: 'Copy qualified name', icon: <Copy size={13} />, onSelect: () => void copyText(qn, 'Qualified name copied') },
    ]
  }

  function openMenu(e: { clientX: number; clientY: number; preventDefault?: () => void }, n: Node) {
    st().select(n.key)
    if (n.t === 'source') ctx.open(e, sourceMenu(n.src))
    else if (n.t === 'db') ctx.open(e, dbMenu(n.src, n.db))
    else if (n.t === 'object') ctx.open(e, objectMenu(n.src, n.db, n.obj))
    else if (n.t === 'schema')
      ctx.open(e, [
        { label: 'Refresh', icon: <RefreshCw size={13} />, onSelect: () => void st().loadSchema(n.src.id, n.db, true) },
        { label: 'New query', icon: <Code2 size={13} />, disabled: !engineMeta(n.src.engine).sql, onSelect: () => void newQuery(n.src, n.db, n.src.engine === 'postgres' ? `SET search_path TO ${n.schema.name};\n\n` : '') },
        { label: 'Copy name', icon: <Copy size={13} />, onSelect: () => void copyText(n.schema.name, 'Name copied') },
      ])
  }

  async function addSqlite() {
    setAdding(true)
    try {
      const src = await api.dataAddSqlite()
      if (src) {
        await st().loadSources()
        st().setExpanded(nodeKey.source(src.id), true)
        void st().loadDatabases(src.id)
        st().select(nodeKey.source(src.id))
        st().setReveal(nodeKey.source(src.id))
        notify('success', 'SQLite file added', src.filePath ?? src.name)
      }
    } catch (e) {
      notify('error', 'Could not add the SQLite file', errMsg(e))
    } finally {
      setAdding(false)
    }
  }

  // ------------------------------------------------------------ render

  const projectName = useCallback((id: string) => projects.find((p) => p.id === id)?.name, [projects])

  // stable row callbacks (latest closure via ref) so memoised rows only re-render when their own props change —
  // arrowing through a schema with thousands of tables must not re-render every row
  const latest = useRef<RowActions>(null as unknown as RowActions)
  latest.current = {
    click: (n, ev) => {
      st().select(n.key)
      if (n.t === 'note') return
      activate(n, ev.detail < 2)
    },
    doubleClick: (n) => {
      if (n.t === 'object') openObject(n.src, n.db, n.obj, { preview: false })
      else if (n.t === 'source') openServer(n.src)
    },
    contextMenu: (n, ev) => {
      ev.preventDefault()
      if (n.t !== 'note' && n.t !== 'group' && n.t !== 'folder') openMenu(ev, n)
    },
    more: (n, ev) => {
      if (n.t !== 'note') openMenu(ev, n)
    },
    start: (n) => {
      if (n.t === 'source') void startSource(n.src).then((ok) => ok && toggleSource(n.src, true))
    },
  }
  const rowActions = useMemo<RowActions>(
    () => ({
      click: (n, ev) => latest.current.click(n, ev),
      doubleClick: (n) => latest.current.doubleClick(n),
      contextMenu: (n, ev) => latest.current.contextMenu(n, ev),
      more: (n, ev) => latest.current.more(n, ev),
      start: (n) => latest.current.start(n),
    }),
    [],
  )

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="flex shrink-0 items-center gap-1.5 px-3 pt-3 pb-2">
        <SearchInput value={query} onChange={setQuery} placeholder="Filter sources & tables" size="sm" className="min-w-0 flex-1" />
        <IconBtn label={showSystem ? 'Hide system databases' : 'Show system databases'} active={showSystem} onClick={() => st().setShowSystem(!showSystem)} size="sm">
          {showSystem ? <Eye size={14} /> : <EyeOff size={14} />}
        </IconBtn>
        <IconBtn label="Add SQLite file" onClick={addSqlite} disabled={adding} size="sm">
          {adding ? <Loader2 size={14} className="animate-spin" /> : <FilePlus2 size={14} />}
        </IconBtn>
        <IconBtn label="Rescan sources (Docker, services, connections, SQLite)" onClick={() => void st().loadSources({ rescan: true })} disabled={rescanning} size="sm">
          <RefreshCw size={14} className={rescanning ? 'animate-spin' : ''} />
        </IconBtn>
      </div>

      {hostFilter && (
        <div className="mx-3 mb-2 flex items-center gap-2 rounded-lg border border-accent/30 bg-accent/8 px-2.5 py-1.5 text-[11.5px] text-slate-300">
          <Server size={12} className="shrink-0 text-accent" />
          <span className="min-w-0 flex-1 truncate">
            Only <b className="text-white">{remoteHosts.find((h) => h.id === hostFilter)?.name ?? 'this server'}</b>
          </span>
          <button type="button" onClick={() => st().setHostFilter(null)} className="shrink-0 text-accent hover:underline">
            Show all
          </button>
        </div>
      )}
      <div ref={listRef} className="min-h-0 flex-1 overflow-y-auto px-2 pb-3" role="tree" aria-label="Data sources" onKeyDown={onKeyDown}>
        {!loaded ? (
          <div className="space-y-2 px-1.5 pt-2">
            {[70, 55, 62, 48, 66].map((w, i) => (
              <div key={i} className="flex items-center gap-2">
                <span className="skeleton h-4 w-4 rounded" />
                <span className="skeleton h-3.5 rounded" style={{ width: `${w}%` }} />
              </div>
            ))}
          </div>
        ) : sourcesError && !sources.length ? (
          <div className="m-2 rounded-xl border border-rose-500/30 bg-rose-500/5 p-3 text-xs">
            <p className="font-medium text-rose-400">Couldn’t discover data sources</p>
            <p className="mt-1 font-mono break-words text-slate-500 select-text">{sourcesError}</p>
            <button onClick={() => void st().loadSources({ rescan: true })} className="mt-2 text-accent hover:underline">
              Try again
            </button>
          </div>
        ) : !sources.length ? (
          <div className="m-2 rounded-xl border border-dashed border-edge p-4 text-center text-xs leading-relaxed text-slate-500">
            <Database size={22} className="mx-auto mb-2 text-slate-600" />
            <p className="font-medium text-slate-300">No databases found</p>
            <p className="mt-1">Start a database container, install a local service, save a connection or add a SQLite file.</p>
          </div>
        ) : q && !nodes.length ? (
          <p className="px-3 py-6 text-center text-xs text-slate-500">
            Nothing matches “{query}”. Only loaded databases are searched — expand a source to include its tables.
          </p>
        ) : (
          nodes.map((n) => (
            <Fragment key={n.key}>
              <TreeRow
                node={n}
                selected={selected === n.key}
                tabStop={tabStop === n.key}
                isOpen={isOpen(n)}
                active={activeKey === n.key}
                hasTab={n.t === 'object' && openObjects.has(n.key)}
                status={n.t === 'source' ? conn[n.src.id] : undefined}
                projectName={projectName}
                actions={rowActions}
              />
            </Fragment>
          ))
        )}
      </div>
      {ctx.element}
      {createDbFor && <CreateDatabaseDialog src={createDbFor} open onClose={() => setCreateDbFor(null)} />}
      {dropDb && <DropDatabaseDialog src={dropDb.src} name={dropDb.name} onClose={() => setDropDb(null)} />}
    </div>
  )
})

// ---------------------------------------------------------------- row

interface RowActions {
  click: (n: Node, e: React.MouseEvent) => void
  doubleClick: (n: Node) => void
  contextMenu: (n: Node, e: React.MouseEvent) => void
  more: (n: Node, e: React.MouseEvent) => void
  start: (n: Node) => void
}

const TreeRow = memo(function TreeRow({
  node: n,
  selected,
  tabStop,
  isOpen,
  active,
  hasTab,
  status,
  projectName,
  actions,
}: {
  node: Node
  selected: boolean
  /** the one row reachable with Tab (roving tabindex) */
  tabStop: boolean
  isOpen: boolean
  active: boolean
  hasTab: boolean
  status?: { status: string; error?: string; latencyMs?: number }
  projectName: (id: string) => string | undefined
  actions: RowActions
}) {
  const onClick = (e: React.MouseEvent) => actions.click(n, e)
  const onDoubleClick = () => actions.doubleClick(n)
  const onContextMenu = (e: React.MouseEvent) => actions.contextMenu(n, e)
  const onMore = (e: React.MouseEvent) => actions.more(n, e)
  const onStart = n.t === 'source' ? () => actions.start(n) : undefined
  if (n.t === 'group') {
    return (
      <button
        type="button"
        data-key={n.key}
        tabIndex={tabStop ? 0 : -1}
        onClick={onClick}
        aria-expanded={isOpen}
        className="mt-2 flex w-full items-center gap-1.5 rounded-md px-2 py-1 text-left text-[10.5px] font-semibold tracking-wider text-slate-500 uppercase outline-none first:mt-0 hover:text-slate-300 focus-visible:ring-1 focus-visible:ring-accent/60"
      >
        <ChevronRight size={11} className={`shrink-0 transition-transform ${isOpen ? 'rotate-90' : ''}`} />
        {n.host ? (
          <>
            <Server size={11} className="shrink-0" />
            <span className={`truncate normal-case ${n.host.environment === 'production' ? 'text-rose-400' : 'text-slate-300'}`}>{n.label}</span>
            <EnvBadge env={n.host.environment} readOnly={n.host.readOnly} size="sm" />
            <StateDot state={n.hostState} className="!h-1.5 !w-1.5" />
          </>
        ) : (
          n.label
        )}
        <span className="ml-auto font-medium tabular-nums">{n.count}</span>
      </button>
    )
  }

  if (n.t === 'note') {
    const Icon = n.tone === 'loading' ? Loader2 : n.tone === 'error' ? AlertTriangle : null
    return (
      <div className="flex min-h-7 items-center gap-1.5 py-1 pr-2 text-[11.5px]" style={{ paddingLeft: 12 + n.depth * 14 + 18 }} role="note">
        {Icon && <Icon size={12} className={`shrink-0 ${n.tone === 'loading' ? 'animate-spin text-slate-500' : 'text-rose-400'}`} />}
        <span className={`min-w-0 flex-1 ${n.tone === 'error' ? 'line-clamp-3 break-words text-rose-400' : n.tone === 'info' ? 'text-slate-400' : 'text-slate-500 italic'}`} title={n.text}>
          {n.text}
        </span>
        {n.action && (
          <button type="button" onClick={n.action.run} className="shrink-0 rounded-md px-1.5 py-0.5 text-[11px] font-medium text-accent hover:bg-accent/10">
            {n.action.label}
          </button>
        )}
      </div>
    )
  }

  const pad = 6 + n.depth * 14
  const expandable = n.t !== 'object' && !(n.t === 'db' && n.src.engine === 'redis')
  let icon: ReactNode = null
  let label: ReactNode = null
  let meta: ReactNode = null
  let title = ''

  if (n.t === 'source') {
    const s = n.src
    const running = s.status === 'running'
    icon = <EngineGlyph engine={s.engine} size={15} muted={!running && s.status !== 'unknown'} />
    const chips = s.projectIds.map(projectName).filter(Boolean) as string[]
    label = (
      <span className="flex min-w-0 items-center gap-1.5">
        <span className={`truncate font-medium ${running || s.status === 'unknown' ? 'text-slate-200' : 'text-slate-500'}`}>{s.name}</span>
        {s.readOnly && (
          <span className="shrink-0 rounded px-1 text-[9.5px] font-bold tracking-wide text-amber-400 ring-1 ring-amber-500/35" title="Read-only — writes are refused">
            RO
          </span>
        )}
        {chips[0] && (
          <span className="hidden min-w-0 shrink items-center gap-0.5 truncate rounded bg-panel2 px-1 text-[10px] text-slate-500 xl:inline-flex" title={`Used by ${chips.join(', ')}`}>
            <FolderKanban size={9} className="shrink-0" />
            <span className="truncate">{chips[0]}</span>
            {chips.length > 1 && <span>+{chips.length - 1}</span>}
          </span>
        )}
      </span>
    )
    const st = status?.status
    meta =
      st === 'connecting' ? (
        <Loader2 size={12} className="shrink-0 animate-spin text-slate-500" />
      ) : st === 'auth' ? (
        <Lock size={11} className="shrink-0 text-amber-400" aria-label="Credentials required" />
      ) : s.status === 'stopped' && s.canStart && onStart ? (
        <button
          type="button"
          tabIndex={-1}
          onClick={(e) => {
            e.stopPropagation()
            onStart()
          }}
          className="flex shrink-0 items-center gap-0.5 rounded px-1 text-[10.5px] font-medium text-emerald-400 opacity-0 group-hover:opacity-100 hover:bg-emerald-500/10"
          title="Start"
        >
          <Play size={10} /> Start
        </button>
      ) : null
    const dot = st === 'connected' ? 'bg-emerald-400' : st === 'error' ? 'bg-rose-400' : running ? 'bg-emerald-400/45' : s.status === 'unknown' ? 'bg-slate-500/50' : 'bg-slate-600/60'
    meta = (
      <>
        {meta}
        <span
          className={`h-1.5 w-1.5 shrink-0 rounded-full ${dot}`}
          title={st === 'connected' ? `Connected${status?.latencyMs != null ? ` · ${status.latencyMs} ms` : ''}` : st === 'error' ? (status?.error ?? 'Error') : `${s.status}`}
        />
      </>
    )
    title = `${engineMeta(s.engine).label}${s.version ? ` ${s.version}` : ''} · ${s.host ?? s.filePath ?? ''}${s.port ? `:${s.port}` : ''}${s.image ? `\n${s.image}` : ''}`
  } else if (n.t === 'db') {
    icon = n.src.engine === 'redis' ? <KeyRound size={13} className="text-slate-500" /> : <Database size={13} className={n.db.isSystem ? 'text-slate-600' : 'text-slate-500'} />
    label = <span className={`truncate ${n.db.isSystem ? 'text-slate-500' : ''}`}>{n.db.name}</span>
    meta = (
      <span className="shrink-0 text-[10.5px] text-slate-500 tabular-nums">
        {n.src.engine === 'redis' ? `${fmtCompact(n.db.tableCount)} keys` : n.db.sizeBytes != null ? fmtBytes(n.db.sizeBytes, { digits: n.db.sizeBytes > 1024 * 1024 * 10 ? 0 : 1 }) : ''}
      </span>
    )
    title = `${n.db.name}${n.db.tableCount != null ? ` · ${n.db.tableCount} ${n.src.engine === 'redis' ? 'keys' : 'objects'}` : ''}${n.db.owner ? ` · owner ${n.db.owner}` : ''}${n.db.encoding ? ` · ${n.db.encoding}` : ''}`
  } else if (n.t === 'schema') {
    icon = <Layers size={13} className="text-slate-500" />
    label = <span className={`truncate ${SYSTEM_SCHEMA.test(n.schema.name) ? 'text-slate-500' : ''}`}>{n.schema.name}</span>
    meta = <span className="shrink-0 text-[10.5px] text-slate-500 tabular-nums">{n.schema.objects.length}</span>
  } else if (n.t === 'folder') {
    label = <span className="truncate text-[11.5px] font-medium text-slate-400">{KIND_LABEL[n.kind]}</span>
    meta = <span className="shrink-0 text-[10.5px] text-slate-500 tabular-nums">{n.count}</span>
  } else if (n.t === 'object') {
    const Icon = KIND_ICON[n.obj.kind]
    icon = <Icon size={13} className={n.obj.kind === 'table' || n.obj.kind === 'collection' ? 'text-accent/80' : 'text-violet-300'} />
    label = <span className="truncate">{n.obj.name}</span>
    meta = n.obj.rowsEstimate != null ? <span className="shrink-0 pr-2.5 text-[10.5px] text-slate-500 tabular-nums">{fmtCompact(n.obj.rowsEstimate)}</span> : null
    title = `${n.obj.schema ? `${n.obj.schema}.` : ''}${n.obj.name}${n.obj.rowsEstimate != null ? ` · ~${n.obj.rowsEstimate.toLocaleString()} rows` : ''}${n.obj.sizeBytes != null ? ` · ${fmtBytes(n.obj.sizeBytes)}` : ''}${n.obj.comment ? `\n${n.obj.comment}` : ''}`
  }

  return (
    <div
      data-key={n.key}
      role="treeitem"
      aria-level={n.depth + 1}
      aria-expanded={expandable ? isOpen : undefined}
      aria-selected={selected}
      tabIndex={tabStop ? 0 : -1}
      onClick={onClick}
      onDoubleClick={onDoubleClick}
      onContextMenu={onContextMenu}
      title={title || undefined}
      className={`dx-tree-row group ${selected || active ? 'dx-tree-row-sel' : ''} ${hasTab && !active ? 'dx-tree-row-open-tab' : ''}`}
      style={{ paddingLeft: pad }}
    >
      {Array.from({ length: n.depth }, (_, i) => (
        <span key={i} className="dx-tree-guide" style={{ left: 13 + i * 14 }} aria-hidden />
      ))}
      <span className="flex w-3.5 shrink-0 items-center justify-center text-slate-500">
        {expandable && <ChevronRight size={12} className={`transition-transform duration-150 ${isOpen ? 'rotate-90' : ''}`} />}
      </span>
      {icon && <span className="flex shrink-0 items-center">{icon}</span>}
      <span className="min-w-0 flex-1">{label}</span>
      {meta}
      {(n.t === 'source' || n.t === 'db' || n.t === 'object') && (
        <button
          type="button"
          tabIndex={-1}
          aria-label="More actions"
          onClick={(e) => {
            e.stopPropagation()
            onMore(e)
          }}
          className="-mr-1 hidden h-5 w-5 shrink-0 items-center justify-center rounded text-slate-500 group-hover:flex hover:bg-panel2 hover:text-slate-200"
        >
          <MoreHorizontal size={13} />
        </button>
      )}
    </div>
  )
})
