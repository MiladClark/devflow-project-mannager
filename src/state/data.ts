/**
 * Data Explorer state: sources, connections, the lazily-loaded object tree,
 * cached table structures and the tabbed workspace (persisted across reloads).
 */
import { create } from 'zustand'
import { api } from '../lib/ipc'
import { readJson, writeJson } from '../lib/data-format'
import { confirmAction } from './confirm'
import type { DataSource, DbInfo, ObjectKind, SchemaNode, SourceCredentials, TableStructure } from '../shared/data'

// ---------------------------------------------------------------- helpers

/** tab id → unapplied edits (TablePanel reports its pending count) */
const dirtyTabs = new Map<string, number>()

export function setTabDirty(tabId: string, pending: number) {
  if (pending > 0) dirtyTabs.set(tabId, pending)
  else dirtyTabs.delete(tabId)
}

/**
 * User-initiated close (×, middle-click, Delete, Ctrl+W, the tab menu): asks
 * before throwing away edits that were never applied to the table.
 */
export async function confirmCloseTabs(tabIds: string[]): Promise<boolean> {
  const n = tabIds.reduce((sum, id) => sum + (dirtyTabs.get(id) ?? 0), 0)
  if (!n) return true
  const ok = await confirmAction({
    title: `Discard ${n} pending change${n > 1 ? 's' : ''}?`,
    message: 'These table edits haven’t been applied yet — closing the tab throws them away.',
    confirmLabel: 'Discard and close',
    variant: 'warning',
  })
  if (ok) tabIds.forEach((id) => dirtyTabs.delete(id))
  return ok
}

/** Tauri rejects with a string, the mock with an Error — normalise both. */
export function errMsg(e: unknown): string {
  if (e == null) return 'Unknown error'
  if (typeof e === 'string') return e
  if (e instanceof Error) return e.message
  if (typeof e === 'object' && 'message' in e) return String((e as { message: unknown }).message)
  try {
    return JSON.stringify(e)
  } catch {
    return String(e)
  }
}

export const dbKey = (sourceId: string, db: string) => `${sourceId}\u0001${db}`
export const objKey = (sourceId: string, db: string, schema: string | null, object: string) => `${sourceId}\u0001${db}\u0001${schema ?? ''}\u0001${object}`

/** Tree node keys (also used for persisted expansion). */
export const nodeKey = {
  source: (s: string) => `s|${s}`,
  db: (s: string, d: string) => `d|${s}|${d}`,
  schema: (s: string, d: string, sc: string) => `c|${s}|${d}|${sc}`,
  folder: (s: string, d: string, sc: string, kind: string) => `f|${s}|${d}|${sc}|${kind}`,
}

export interface Loadable<T> {
  loading: boolean
  error: string | null
  data: T | null
}

export type ConnStatus = 'idle' | 'connecting' | 'connected' | 'error' | 'auth'
export interface ConnState {
  status: ConnStatus
  error?: string
  serverVersion?: string
  latencyMs?: number
}

// ---------------------------------------------------------------- tabs

interface TabBase {
  id: string
  sourceId: string
  /** a newer tab replaces this preview tab on single click (VS Code-style) */
  preview?: boolean
}
export interface ServerTabState extends TabBase {
  kind: 'server'
}
export interface TableTabState extends TabBase {
  kind: 'table'
  database: string
  schema: string | null
  object: string
  objectKind: ObjectKind
  sub: 'data' | 'structure' | 'ddl'
}
export interface QueryTabState extends TabBase {
  kind: 'query'
  database: string
  sql: string
  title: string
}
export interface RedisTabState extends TabBase {
  kind: 'redis'
  db: number
}
export interface MongoTabState extends TabBase {
  kind: 'mongo'
  database: string
  collection: string
}
export interface ShellTabState extends TabBase {
  kind: 'shell'
  sessionId: string
  database: string | null
}
export type WorkTab = ServerTabState | TableTabState | QueryTabState | RedisTabState | MongoTabState | ShellTabState

type NewTab =
  | Omit<ServerTabState, 'id'>
  | Omit<TableTabState, 'id'>
  | Omit<QueryTabState, 'id' | 'title'> & { title?: string }
  | Omit<RedisTabState, 'id'>
  | Omit<MongoTabState, 'id'>
  | Omit<ShellTabState, 'id'>

/** Same thing opened twice → focus the existing tab. Query and shell tabs are always new. */
function sameTab(a: WorkTab, b: NewTab): boolean {
  if (a.kind !== b.kind || a.sourceId !== b.sourceId) return false
  switch (b.kind) {
    case 'server':
      return true
    case 'table': {
      const x = a as TableTabState
      return x.database === b.database && (x.schema ?? '') === (b.schema ?? '') && x.object === b.object
    }
    case 'redis':
      return (a as RedisTabState).db === b.db
    case 'mongo': {
      const x = a as MongoTabState
      return x.database === b.database && x.collection === b.collection
    }
    default:
      return false
  }
}

const TABS_KEY = 'devflow-data-tabs-v1'
const PREFS_KEY = 'devflow-data-prefs-v1'

interface Persisted {
  tabs: WorkTab[]
  active: string | null
}
interface Prefs {
  showSystem: boolean
  expanded: string[]
  queryCounter: number
}

let tabSeq = 0
const newId = () => `t${Date.now().toString(36)}${(++tabSeq).toString(36)}`

// ---------------------------------------------------------------- store

interface DataState {
  sources: DataSource[]
  sourcesLoaded: boolean
  sourcesError: string | null
  rescanning: boolean
  conn: Record<string, ConnState>
  dbs: Record<string, Loadable<DbInfo[]>>
  schemas: Record<string, Loadable<SchemaNode[]>>
  structures: Record<string, TableStructure>
  expanded: Record<string, boolean>
  showSystem: boolean
  tabs: WorkTab[]
  active: string | null
  queryCounter: number
  /** source waiting for the credentials dialog */
  credPrompt: { sourceId: string; error?: string } | null
  /** tree selection (keyboard focus) */
  selected: string | null
  /** set by the page when the tree should scroll a node into view */
  reveal: string | null
  /** tree shows only the databases of this SSH server (Servers → "Databases") */
  hostFilter: string | null
  setHostFilter: (id: string | null) => void

  loadSources: (opts?: { rescan?: boolean }) => Promise<void>
  patchSource: (id: string, patch: Partial<DataSource>) => void
  connect: (sourceId: string, opts?: { interactive?: boolean; creds?: SourceCredentials }) => Promise<boolean>
  disconnect: (sourceId: string) => Promise<void>
  /** `interactive: false` never pops the credentials dialog (the tree shows "Sign in" instead) */
  loadDatabases: (sourceId: string, force?: boolean, opts?: { interactive?: boolean }) => Promise<DbInfo[] | null>
  loadSchema: (sourceId: string, db: string, force?: boolean) => Promise<SchemaNode[] | null>
  getStructure: (sourceId: string, db: string, schema: string | null, object: string, force?: boolean) => Promise<TableStructure>
  invalidate: (sourceId: string, db?: string) => void
  setExpanded: (key: string, open: boolean) => void
  setShowSystem: (v: boolean) => void
  select: (key: string | null) => void
  setReveal: (key: string | null) => void

  openTab: (tab: NewTab, opts?: { preview?: boolean }) => string
  closeTab: (id: string) => void
  closeOthers: (id: string) => void
  closeAll: () => void
  setActive: (id: string | null) => void
  updateTab: (id: string, patch: Partial<WorkTab>) => void
  moveTab: (from: number, to: number) => void
  pinTab: (id: string) => void

  answerCredentials: (ok: boolean) => void
}

const pendingCreds = new Map<string, (ok: boolean) => void>()
const inflightConnect = new Map<string, Promise<boolean>>()
const inflightDbs = new Map<string, Promise<DbInfo[] | null>>()
const inflightSchema = new Map<string, Promise<SchemaNode[] | null>>()
const inflightStructure = new Map<string, Promise<TableStructure>>()
/** bumped on disconnect — loads that were in flight must not repopulate the cleared tree */
const sessionGen = new Map<string, number>()
const genOf = (sourceId: string) => sessionGen.get(sourceId) ?? 0

function restore(): { tabs: WorkTab[]; active: string | null; prefs: Prefs } {
  const p = readJson<Persisted>(TABS_KEY, { tabs: [], active: null })
  const prefs = readJson<Prefs>(PREFS_KEY, { showSystem: false, expanded: [], queryCounter: 0 })
  // shell sessions belong to the backend process — validated asynchronously in DataExplorer
  const tabs = Array.isArray(p.tabs) ? p.tabs.filter((t) => t && typeof t.id === 'string' && typeof t.sourceId === 'string').map((t) => ({ ...t, preview: false })) : []
  const active = tabs.some((t) => t.id === p.active) ? p.active : (tabs[0]?.id ?? null)
  return { tabs, active, prefs: { showSystem: !!prefs.showSystem, expanded: Array.isArray(prefs.expanded) ? prefs.expanded : [], queryCounter: Number(prefs.queryCounter) || 0 } }
}

const initial = typeof window === 'undefined' ? { tabs: [], active: null, prefs: { showSystem: false, expanded: [], queryCounter: 0 } } : restore()

let persistTimer: ReturnType<typeof setTimeout> | null = null

export const useData = create<DataState>((set, get) => {
  function persist() {
    if (persistTimer) clearTimeout(persistTimer)
    persistTimer = setTimeout(() => {
      const s = get()
      writeJson(TABS_KEY, { tabs: s.tabs.map((t) => ({ ...t, preview: false })), active: s.active } satisfies Persisted)
      writeJson(PREFS_KEY, {
        showSystem: s.showSystem,
        expanded: Object.entries(s.expanded)
          .filter(([, v]) => v)
          .map(([k]) => k)
          .slice(-400),
        queryCounter: s.queryCounter,
      } satisfies Prefs)
    }, 250)
  }

  function setConn(id: string, c: ConnState) {
    set((s) => ({ conn: { ...s.conn, [id]: c } }))
  }

  return {
    sources: [],
    sourcesLoaded: false,
    sourcesError: null,
    rescanning: false,
    conn: {},
    dbs: {},
    schemas: {},
    structures: {},
    expanded: Object.fromEntries(initial.prefs.expanded.map((k) => [k, true])),
    showSystem: initial.prefs.showSystem,
    tabs: initial.tabs,
    active: initial.active,
    queryCounter: initial.prefs.queryCounter,
    credPrompt: null,
    selected: null,
    reveal: null,
    hostFilter: null,
    setHostFilter: (id) => set({ hostFilter: id }),

    loadSources: async (opts) => {
      if (opts?.rescan) set({ rescanning: true })
      try {
        const list = opts?.rescan ? await api.dataRescan() : await api.dataSources()
        set({ sources: list, sourcesLoaded: true, sourcesError: null })
        // a source that stopped (or vanished) is no longer connected
        const conn = { ...get().conn }
        let changed = false
        for (const [id, c] of Object.entries(conn)) {
          const src = list.find((s) => s.id === id)
          if ((!src || src.status === 'stopped') && c.status === 'connected') {
            conn[id] = { status: 'idle' }
            changed = true
          }
        }
        if (changed) set({ conn })
      } catch (e) {
        set({ sourcesError: errMsg(e), sourcesLoaded: true })
      } finally {
        if (opts?.rescan) set({ rescanning: false })
      }
    },

    patchSource: (id, patch) => set((s) => ({ sources: s.sources.map((x) => (x.id === id ? { ...x, ...patch } : x)) })),

    connect: (sourceId, opts = {}) => {
      const interactive = opts.interactive ?? true
      const cur = get().conn[sourceId]
      if (cur?.status === 'connected' && !opts.creds) return Promise.resolve(true)
      const existing = inflightConnect.get(sourceId)
      if (existing && !opts.creds) return existing
      const run = (async () => {
        setConn(sourceId, { status: 'connecting' })
        let res
        try {
          res = await api.dataConnect(sourceId, opts.creds)
        } catch (e) {
          res = { ok: false, error: errMsg(e) }
        }
        if (res.ok) {
          setConn(sourceId, { status: 'connected', serverVersion: res.serverVersion, latencyMs: res.latencyMs })
          if (opts.creds?.remember) get().patchSource(sourceId, { hasPassword: true })
          return true
        }
        if (res.needsCredentials) {
          setConn(sourceId, { status: 'auth', error: res.error })
          if (!interactive) return false
          // one dialog at a time: while another source's prompt is open, this one stays in
          // the "Sign in" state instead of replacing it (and orphaning that promise)
          const open = get().credPrompt
          if (open && open.sourceId !== sourceId) return false
          // the dialog resolves this promise (retrying connect itself)
          return new Promise<boolean>((resolve) => {
            pendingCreds.get(sourceId)?.(false)
            pendingCreds.set(sourceId, resolve)
            set({ credPrompt: { sourceId, error: opts.creds ? res.error : undefined } })
          })
        }
        setConn(sourceId, { status: 'error', error: res.error ?? 'Could not connect' })
        return false
      })()
      inflightConnect.set(sourceId, run)
      void run.finally(() => {
        if (inflightConnect.get(sourceId) === run) inflightConnect.delete(sourceId)
      })
      return run
    },

    answerCredentials: (ok) => {
      const p = get().credPrompt
      if (!p) return
      set({ credPrompt: null })
      const resolve = pendingCreds.get(p.sourceId)
      pendingCreds.delete(p.sourceId)
      resolve?.(ok)
    },

    disconnect: async (sourceId) => {
      sessionGen.set(sourceId, genOf(sourceId) + 1)
      try {
        await api.dataDisconnect(sourceId)
      } catch {
        /* already gone */
      }
      set((s) => {
        const dbs = { ...s.dbs }
        delete dbs[sourceId]
        const schemas = Object.fromEntries(Object.entries(s.schemas).filter(([k]) => !k.startsWith(`${sourceId}\u0001`)))
        const structures = Object.fromEntries(Object.entries(s.structures).filter(([k]) => !k.startsWith(`${sourceId}\u0001`)))
        return { conn: { ...s.conn, [sourceId]: { status: 'idle' } }, dbs, schemas, structures }
      })
    },

    loadDatabases: (sourceId, force, opts) => {
      const cur = get().dbs[sourceId]
      if (cur?.data && !force) return Promise.resolve(cur.data)
      const inflight = inflightDbs.get(sourceId)
      if (inflight) return inflight
      const run = (async () => {
        const gen = genOf(sourceId)
        set((s) => ({ dbs: { ...s.dbs, [sourceId]: { loading: true, error: null, data: s.dbs[sourceId]?.data ?? null } } }))
        const ok = await get().connect(sourceId, { interactive: opts?.interactive ?? true })
        if (gen !== genOf(sourceId)) return null
        if (!ok) {
          const c = get().conn[sourceId]
          set((s) => ({ dbs: { ...s.dbs, [sourceId]: { loading: false, error: c?.status === 'auth' ? null : (c?.error ?? null), data: null } } }))
          return null
        }
        try {
          const data = await api.dataDatabases(sourceId)
          if (gen !== genOf(sourceId)) return null
          set((s) => ({ dbs: { ...s.dbs, [sourceId]: { loading: false, error: null, data } } }))
          return data
        } catch (e) {
          if (gen === genOf(sourceId)) set((s) => ({ dbs: { ...s.dbs, [sourceId]: { loading: false, error: errMsg(e), data: null } } }))
          return null
        }
      })()
      inflightDbs.set(sourceId, run)
      void run.finally(() => inflightDbs.delete(sourceId))
      return run
    },

    loadSchema: (sourceId, db, force) => {
      const k = dbKey(sourceId, db)
      const cur = get().schemas[k]
      if (cur?.data && !force) return Promise.resolve(cur.data)
      const inflight = inflightSchema.get(k)
      if (inflight) return inflight
      const run = (async () => {
        const gen = genOf(sourceId)
        set((s) => ({ schemas: { ...s.schemas, [k]: { loading: true, error: null, data: s.schemas[k]?.data ?? null } } }))
        const ok = await get().connect(sourceId, { interactive: true })
        if (gen !== genOf(sourceId)) return null
        if (!ok) {
          set((s) => ({ schemas: { ...s.schemas, [k]: { loading: false, error: get().conn[sourceId]?.error ?? 'Not connected', data: null } } }))
          return null
        }
        try {
          const data = await api.dataSchema(sourceId, db)
          if (gen !== genOf(sourceId)) return null
          set((s) => ({ schemas: { ...s.schemas, [k]: { loading: false, error: null, data } } }))
          return data
        } catch (e) {
          if (gen === genOf(sourceId)) set((s) => ({ schemas: { ...s.schemas, [k]: { loading: false, error: errMsg(e), data: null } } }))
          return null
        }
      })()
      inflightSchema.set(k, run)
      void run.finally(() => inflightSchema.delete(k))
      return run
    },

    getStructure: (sourceId, db, schema, object, force) => {
      const k = objKey(sourceId, db, schema, object)
      const cached = get().structures[k]
      if (cached && !force) return Promise.resolve(cached)
      const inflight = inflightStructure.get(k)
      if (inflight && !force) return inflight
      const run = (async () => {
        const ok = await get().connect(sourceId, { interactive: false })
        if (!ok) throw new Error(get().conn[sourceId]?.error ?? 'Not connected')
        const st = await api.dataStructure(sourceId, db, schema, object)
        set((s) => ({ structures: { ...s.structures, [k]: st } }))
        return st
      })()
      inflightStructure.set(k, run)
      void run
        .finally(() => {
          // a forced reload may have replaced this entry — don't drop the newer one
          if (inflightStructure.get(k) === run) inflightStructure.delete(k)
        })
        .catch(() => {})
      return run
    },

    invalidate: (sourceId, db) => {
      set((s) => {
        if (db) {
          const k = dbKey(sourceId, db)
          const schemas = { ...s.schemas }
          delete schemas[k]
          const structures = Object.fromEntries(Object.entries(s.structures).filter(([key]) => !key.startsWith(`${k}\u0001`)))
          return { schemas, structures }
        }
        const dbs = { ...s.dbs }
        delete dbs[sourceId]
        return { dbs }
      })
    },

    setExpanded: (key, open) => {
      set((s) => ({ expanded: { ...s.expanded, [key]: open } }))
      persist()
    },
    setShowSystem: (v) => {
      set({ showSystem: v })
      persist()
    },
    select: (key) => set({ selected: key }),
    setReveal: (key) => set({ reveal: key }),

    openTab: (tab, opts) => {
      const s = get()
      const existing = s.tabs.find((t) => sameTab(t, tab))
      if (existing) {
        const patch: Partial<WorkTab> = {}
        if (!opts?.preview && existing.preview) patch.preview = false
        if (tab.kind === 'table' && (existing as TableTabState).sub !== tab.sub) (patch as Partial<TableTabState>).sub = tab.sub
        set({
          tabs: Object.keys(patch).length ? s.tabs.map((t) => (t.id === existing.id ? ({ ...t, ...patch } as WorkTab) : t)) : s.tabs,
          active: existing.id,
        })
        persist()
        return existing.id
      }
      const id = newId()
      let created: WorkTab
      let counter = s.queryCounter
      if (tab.kind === 'query') {
        counter += 1
        created = { ...tab, id, title: tab.title ?? `Query ${counter}` } as QueryTabState
      } else {
        created = { ...tab, id } as WorkTab
      }
      created.preview = !!opts?.preview
      // a preview tab replaces the previous preview tab in place
      const prevPreview = opts?.preview ? s.tabs.findIndex((t) => t.preview) : -1
      let tabs: WorkTab[]
      if (prevPreview !== -1) {
        tabs = [...s.tabs]
        tabs[prevPreview] = created
      } else {
        const at = s.active ? s.tabs.findIndex((t) => t.id === s.active) : -1
        tabs = at === -1 ? [...s.tabs, created] : [...s.tabs.slice(0, at + 1), created, ...s.tabs.slice(at + 1)]
      }
      set({ tabs, active: id, queryCounter: counter })
      persist()
      return id
    },

    closeTab: (id) => {
      const s = get()
      const i = s.tabs.findIndex((t) => t.id === id)
      if (i === -1) return
      const tab = s.tabs[i]
      if (tab.kind === 'shell') void api.termDispose(tab.sessionId).catch(() => {})
      const tabs = s.tabs.filter((t) => t.id !== id)
      const active = s.active === id ? (tabs[i]?.id ?? tabs[i - 1]?.id ?? null) : s.active
      set({ tabs, active })
      persist()
    },
    closeOthers: (id) => {
      const s = get()
      for (const t of s.tabs) if (t.id !== id && t.kind === 'shell') void api.termDispose(t.sessionId).catch(() => {})
      set({ tabs: s.tabs.filter((t) => t.id === id), active: id })
      persist()
    },
    closeAll: () => {
      for (const t of get().tabs) if (t.kind === 'shell') void api.termDispose(t.sessionId).catch(() => {})
      set({ tabs: [], active: null })
      persist()
    },
    setActive: (id) => {
      set({ active: id })
      persist()
    },
    updateTab: (id, patch) => {
      set((s) => ({ tabs: s.tabs.map((t) => (t.id === id ? ({ ...t, ...patch } as WorkTab) : t)) }))
      persist()
    },
    moveTab: (from, to) => {
      const tabs = [...get().tabs]
      if (from < 0 || from >= tabs.length || to < 0 || to >= tabs.length || from === to) return
      const [t] = tabs.splice(from, 1)
      tabs.splice(to, 0, t)
      set({ tabs })
      persist()
    },
    pinTab: (id) => get().updateTab(id, { preview: false }),
  }
})

export function useSource(id: string | null | undefined): DataSource | undefined {
  return useData((s) => (id ? s.sources.find((x) => x.id === id) : undefined))
}

// ---------------------------------------------------------------- query history & snippets

export interface HistoryEntry {
  id: string
  sql: string
  sourceId: string
  sourceName: string
  database: string
  ts: number
  ok: boolean
  tookMs: number | null
  rows: number | null
  error?: string
}
export interface Snippet {
  id: string
  name: string
  sql: string
  createdAt: number
}

const HISTORY_KEY = 'devflow-data-history-v1'
const SNIPPETS_KEY = 'devflow-data-snippets-v1'
const HISTORY_CAP = 300

interface LibraryState {
  history: HistoryEntry[]
  snippets: Snippet[]
  addHistory: (e: Omit<HistoryEntry, 'id' | 'ts'>) => void
  clearHistory: () => void
  removeHistory: (id: string) => void
  saveSnippet: (name: string, sql: string) => Snippet
  renameSnippet: (id: string, name: string) => void
  removeSnippet: (id: string) => void
}

export const useLibrary = create<LibraryState>((set, get) => ({
  history: readJson<HistoryEntry[]>(HISTORY_KEY, []),
  snippets: readJson<Snippet[]>(SNIPPETS_KEY, []),
  addHistory: (e) => {
    const entry: HistoryEntry = { ...e, id: newId(), ts: Date.now() }
    // collapse an immediate re-run of the same statement
    const prev = get().history[0]
    const rest = prev && prev.sql === e.sql && prev.sourceId === e.sourceId && prev.database === e.database ? get().history.slice(1) : get().history
    const history = [entry, ...rest].slice(0, HISTORY_CAP)
    set({ history })
    writeJson(HISTORY_KEY, history)
  },
  clearHistory: () => {
    set({ history: [] })
    writeJson(HISTORY_KEY, [])
  },
  removeHistory: (id) => {
    const history = get().history.filter((h) => h.id !== id)
    set({ history })
    writeJson(HISTORY_KEY, history)
  },
  saveSnippet: (name, sql) => {
    const sn: Snippet = { id: newId(), name: name.trim() || 'Untitled snippet', sql, createdAt: Date.now() }
    const snippets = [sn, ...get().snippets]
    set({ snippets })
    writeJson(SNIPPETS_KEY, snippets)
    return sn
  },
  renameSnippet: (id, name) => {
    const snippets = get().snippets.map((s) => (s.id === id ? { ...s, name } : s))
    set({ snippets })
    writeJson(SNIPPETS_KEY, snippets)
  },
  removeSnippet: (id) => {
    const snippets = get().snippets.filter((s) => s.id !== id)
    set({ snippets })
    writeJson(SNIPPETS_KEY, snippets)
  },
}))
