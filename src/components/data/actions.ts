/**
 * Explorer actions shared by the tree, tabs and panels (open tabs, start /
 * connect sources, open shells). Pure functions over the data store.
 */
import { api } from '../../lib/ipc'
import { notify } from '../../state/notifications'
import { errMsg, useData } from '../../state/data'
import { useRemote } from '../../state/remote'
import { engineMeta, qualifiedName } from '../../lib/data-format'
import type { DataSource, DbObject } from '../../shared/data'
import { flash } from './ui'

export function defaultDatabase(src: DataSource): string | null {
  const st = useData.getState()
  const dbs = st.dbs[src.id]?.data
  if (src.database && (!dbs || dbs.some((d) => d.name === src.database))) return src.database
  return dbs?.find((d) => !d.isSystem)?.name ?? dbs?.[0]?.name ?? src.database ?? null
}

/**
 * Open a local Docker source's container in Containers. When Containers is
 * pointed at a remote server, switch it back to this computer first — the id
 * only exists on the local engine.
 */
export async function showContainer(src: DataSource, navigate: (to: string) => void) {
  if (!src.containerId) return
  const remote = useRemote.getState()
  if (!src.hostId && remote.context != null && !(await remote.setContext(null))) return
  navigate(`/containers/${encodeURIComponent(src.containerId)}`)
}

export function openServer(src: DataSource) {
  useData.getState().openTab({ kind: 'server', sourceId: src.id })
}

export function openObject(src: DataSource, database: string, obj: DbObject, opts: { preview?: boolean; sub?: 'data' | 'structure' | 'ddl' } = {}) {
  const st = useData.getState()
  if (obj.kind === 'collection') {
    st.openTab({ kind: 'mongo', sourceId: src.id, database, collection: obj.name }, { preview: opts.preview })
    return
  }
  if (obj.kind === 'keyspace') {
    st.openTab({ kind: 'redis', sourceId: src.id, db: Number(database.replace(/\D/g, '')) || 0 }, { preview: opts.preview })
    return
  }
  st.openTab({ kind: 'table', sourceId: src.id, database, schema: obj.schema, object: obj.name, objectKind: obj.kind, sub: opts.sub ?? 'data' }, { preview: opts.preview })
}

export async function newQuery(src: DataSource, database?: string | null, sql = '') {
  const st = useData.getState()
  let db = database ?? defaultDatabase(src)
  if (!db) {
    const list = await st.loadDatabases(src.id)
    db = list?.find((d) => !d.isSystem)?.name ?? list?.[0]?.name ?? null
  }
  if (!db) {
    notify('error', 'Pick a database first', `${src.name} has no database to query`)
    return
  }
  st.openTab({ kind: 'query', sourceId: src.id, database: db, sql })
}

export function selectSql(src: DataSource, obj: DbObject, limit = 100): string {
  return `SELECT *\nFROM ${qualifiedName(src.engine, obj.schema, obj.name)}\nLIMIT ${limit};`
}

export async function startSource(src: DataSource): Promise<boolean> {
  const label = src.origin === 'docker' ? `container ${src.containerName ?? src.name}` : `service ${src.serviceName ?? src.name}`
  flash(`Starting ${label}…`)
  try {
    const res = await api.dataStartSource(src.id)
    if (!res.ok) {
      notify('error', `Could not start ${src.name}`, res.error)
      return false
    }
    notify('success', `${src.name} started`, engineMeta(src.engine).label)
    await useData.getState().loadSources()
    return true
  } catch (e) {
    notify('error', `Could not start ${src.name}`, errMsg(e))
    return false
  }
}

export async function openShell(src: DataSource, database?: string | null) {
  try {
    const res = await api.dataOpenShell(src.id, database ?? null)
    if (!res.ok || !res.sessionId) {
      notify('error', `Could not open a shell for ${src.name}`, res.error)
      return
    }
    useData.getState().openTab({ kind: 'shell', sourceId: src.id, sessionId: res.sessionId, database: database ?? null })
  } catch (e) {
    notify('error', `Could not open a shell for ${src.name}`, errMsg(e))
  }
}

export async function setReadOnly(src: DataSource, on: boolean) {
  try {
    const res = await api.dataSetReadOnly(src.id, on)
    if (!res.ok) {
      notify('error', 'Could not change read-only mode', res.error)
      return
    }
    useData.getState().patchSource(src.id, { readOnly: on })
    flash(on ? `${src.name} is now read-only` : `${src.name} is writable again`)
    // the backend folds in other locks (a read-only SSH server) — take its word for the final state
    void useData.getState().loadSources()
  } catch (e) {
    notify('error', 'Could not change read-only mode', errMsg(e))
  }
}

export async function forgetCredentials(src: DataSource) {
  try {
    const res = await api.dataForgetCredentials(src.id)
    if (!res.ok) {
      notify('error', 'Could not forget credentials', res.error)
      return
    }
    await useData.getState().disconnect(src.id)
    useData.getState().patchSource(src.id, { hasPassword: false })
    flash('Saved credentials removed')
  } catch (e) {
    notify('error', 'Could not forget credentials', errMsg(e))
  }
}

export function shellName(src: DataSource): string {
  switch (src.engine) {
    case 'postgres':
      return 'psql'
    case 'mysql':
      return 'mysql'
    case 'mariadb':
      return 'mariadb'
    case 'sqlite':
      return 'sqlite3'
    case 'mongodb':
      return 'mongosh'
    case 'redis':
      return 'redis-cli'
  }
}

/** "postgresql://user@127.0.0.1:5432/app_db" (no password — never copied implicitly) */
export function connectionUri(src: DataSource, database?: string | null): string {
  if (src.engine === 'sqlite') return src.filePath ?? ''
  const scheme = src.engine === 'postgres' ? 'postgresql' : src.engine === 'mongodb' ? 'mongodb' : src.engine === 'redis' ? 'redis' : 'mysql'
  const user = src.user ? `${encodeURIComponent(src.user)}@` : ''
  const db = database ?? src.database
  return `${scheme}://${user}${src.host ?? '127.0.0.1'}${src.port ? `:${src.port}` : ''}${db && src.engine !== 'redis' ? `/${db}` : ''}`
}
