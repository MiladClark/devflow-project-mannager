/**
 * Search data that isn't already in a store: saved DB connections, each
 * project's npm scripts, its .env files and the variable NAMES in them
 * (values are never kept here). Loaded when the search opens, reused for a
 * minute, refreshed in the background after that.
 */
import { create } from 'zustand'
import { api } from '../ipc'
import type { DbConnection, EnvFileInfo, Project, ProjectScript } from '../../shared/types'

const FRESH_MS = 60_000
const MAX_PROJECTS = 60
const MAX_KEYS_PER_FILE = 300

interface ExtrasState {
  connections: DbConnection[]
  scripts: Record<string, ProjectScript[]>
  envFiles: Record<string, EnvFileInfo[]>
  /** `${projectId}\u0000${fileName}` → variable names */
  envKeys: Record<string, string[]>
  loading: boolean
  loadedAt: number
}

export const useSearchExtras = create<ExtrasState>(() => ({
  connections: [],
  scripts: {},
  envFiles: {},
  envKeys: {},
  loading: false,
  loadedAt: 0,
}))

/** Run `fn` over `items` with at most `limit` in flight. */
async function pool<T>(items: T[], limit: number, fn: (t: T) => Promise<void>) {
  let i = 0
  const workers = Array.from({ length: Math.min(limit, items.length) }, async () => {
    while (i < items.length) {
      const t = items[i++]
      try {
        await fn(t)
      } catch {
        /* one project failing must not hide the others */
      }
    }
  })
  await Promise.all(workers)
}

let inflight: Promise<void> | null = null

export function ensureSearchExtras(projects: Project[], force = false): Promise<void> {
  const st = useSearchExtras.getState()
  if (inflight) return inflight
  if (!force && Date.now() - st.loadedAt < FRESH_MS) return Promise.resolve()
  useSearchExtras.setState({ loading: true })
  inflight = (async () => {
    const list = projects.slice(0, MAX_PROJECTS)
    const scripts: Record<string, ProjectScript[]> = {}
    const envFiles: Record<string, EnvFileInfo[]> = {}
    const envKeys: Record<string, string[]> = {}
    let connections: DbConnection[] = st.connections
    await Promise.all([
      api
        .listConnections()
        .then((c) => {
          connections = c
        })
        .catch(() => {}),
      pool(list, 4, async (p) => {
        const [sc, files] = await Promise.all([api.listScripts(p.id).catch(() => [] as ProjectScript[]), api.listEnvFiles(p.id).catch(() => [] as EnvFileInfo[])])
        scripts[p.id] = sc.filter((s) => !s.hidden)
        envFiles[p.id] = files
        for (const f of files) {
          const res = await api.readEnvFile(p.id, f.name).catch(() => null)
          if (!res?.ok || !res.lines) continue
          // names only: a search index must never hold secret values
          envKeys[`${p.id}\u0000${f.name}`] = res.lines
            .filter((l) => l.type === 'pair' && l.key)
            .map((l) => l.key as string)
            .slice(0, MAX_KEYS_PER_FILE)
        }
      }),
    ])
    useSearchExtras.setState({ connections, scripts, envFiles, envKeys, loading: false, loadedAt: Date.now() })
  })().finally(() => {
    inflight = null
    if (useSearchExtras.getState().loading) useSearchExtras.setState({ loading: false })
  })
  return inflight
}
