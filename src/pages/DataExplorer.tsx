import { Component, memo, useCallback, useEffect, useRef, useState, type ReactNode } from 'react'
import { useSearchParams } from 'react-router-dom'
import { AlertTriangle, DatabaseZap, PanelLeftClose, PanelLeftOpen } from 'lucide-react'
import { api, isElectron } from '../lib/ipc'
import { notify } from '../state/notifications'
import { confirmCloseTabs, errMsg, nodeKey, useData, type WorkTab } from '../state/data'
import { useRemote, useRemoteLive } from '../state/remote'
import { engineMeta, readJson, writeJson } from '../lib/data-format'
import { SourceTree } from '../components/data/SourceTree'
import { TabStrip } from '../components/data/TabStrip'
import { SourceGate } from '../components/data/SourceGate'
import { ServerPanel } from '../components/data/ServerPanel'
import { TablePanel } from '../components/data/TablePanel'
import { QueryPanel } from '../components/data/QueryPanel'
import { RedisPanel } from '../components/data/RedisPanel'
import { MongoPanel } from '../components/data/MongoPanel'
import { ShellPanel } from '../components/data/ShellPanel'
import { WelcomePanel } from '../components/data/WelcomePanel'
import { CredentialsDialog } from '../components/data/CredentialsDialog'
import { Btn, FlashHost, IconBtn, SplitHandle, useSplitter } from '../components/data/ui'
import { newQuery, openServer } from '../components/data/actions'

const TREE_KEY = 'devflow-data-tree-hidden'
/** restored (persisted) shell tabs are validated against the live PTYs once per page load */
let shellsRestoreChecked = false

/** A crashing panel stays inside its tab (with a way out) instead of blanking the app. */
class PanelBoundary extends Component<{ tabId: string; children: ReactNode }, { error: Error | null }> {
  state: { error: Error | null } = { error: null }
  static getDerivedStateFromError(error: Error) {
    return { error }
  }
  componentDidCatch(error: Error) {
    notify('error', 'A Data Explorer panel crashed', error.message)
  }
  render() {
    if (!this.state.error) return this.props.children
    return (
      <div className="flex h-full flex-col items-center justify-center gap-3 p-8 text-center">
        <AlertTriangle size={24} className="text-rose-400" />
        <div>
          <p className="text-sm font-semibold text-slate-200">This tab hit an unexpected error</p>
          <p className="mt-1 max-w-md font-mono text-xs break-words text-slate-500 select-text">{this.state.error.message}</p>
        </div>
        <div className="flex gap-2">
          <Btn variant="secondary" size="sm" onClick={() => this.setState({ error: null })}>
            Try again
          </Btn>
          <Btn variant="ghost" size="sm" onClick={() => useData.getState().closeTab(this.props.tabId)}>
            Close tab
          </Btn>
        </div>
      </div>
    )
  }
}

const TabContent = memo(function TabContent({ tab, visible }: { tab: WorkTab; visible: boolean }) {
  const src = useData((s) => s.sources.find((x) => x.id === tab.sourceId))
  if (tab.kind === 'shell') return <ShellPanel tab={tab} src={src} />
  return (
    <SourceGate sourceId={tab.sourceId}>
      {(s) => {
        switch (tab.kind) {
          case 'server':
            return <ServerPanel src={s} />
          case 'table':
            return <TablePanel tab={tab} src={s} />
          case 'query':
            return <QueryPanel tab={tab} src={s} visible={visible} />
          case 'redis':
            return <RedisPanel tab={tab} src={s} />
          case 'mongo':
            return <MongoPanel tab={tab} src={s} />
        }
      }}
    </SourceGate>
  )
})

/**
 * Data Explorer — a database client for every source DevFlow discovers
 * (Docker containers, local services, saved connections, SQLite files):
 * source tree on the left, a persistent tabbed workspace on the right.
 */
export function DataExplorer() {
  const [params, setParams] = useSearchParams()
  const tabs = useData((s) => s.tabs)
  const active = useData((s) => s.active)
  const sources = useData((s) => s.sources)
  const loaded = useData((s) => s.sourcesLoaded)
  const conn = useData((s) => s.conn)
  const st = useData.getState
  const [treeHidden, setTreeHidden] = useState(() => readJson<boolean>(TREE_KEY, false))
  const split = useSplitter({ storageKey: 'devflow-data-tree-w', initial: 300, min: 220, max: () => Math.min(560, window.innerWidth * 0.45) })
  const workspaceRef = useRef<HTMLDivElement>(null)

  // sources: load once, refresh when Docker or saved connections change
  useEffect(() => {
    void st().loadSources()
    let t: ReturnType<typeof setTimeout> | null = null
    const refresh = () => {
      if (t) clearTimeout(t)
      t = setTimeout(() => void st().loadSources(), 600)
    }
    const offDocker = api.onDockerChanged(refresh)
    const offConn = api.onConnectionsChanged(refresh)
    return () => {
      if (t) clearTimeout(t)
      offDocker()
      offConn()
    }
  }, [st])

  // restored shell tabs whose PTY no longer exists are dropped
  useEffect(() => {
    const firstMount = !shellsRestoreChecked
    shellsRestoreChecked = true
    const shells = st().tabs.filter((t) => t.kind === 'shell')
    if (!shells.length) return
    void api
      .termList()
      .then((list) => {
        const alive = new Set(list.map((x) => x.sessionId))
        for (const t of shells) if (t.kind === 'shell' && !alive.has(t.sessionId) && !t.sessionId.startsWith('mock-sh-')) st().closeTab(t.id)
        // preview shells live in memory only: whatever was persisted before this page load is gone
        if (firstMount) for (const t of shells) if (t.kind === 'shell' && t.sessionId.startsWith('mock-sh-')) st().closeTab(t.id)
      })
      .catch(() => {})
  }, [st])

  // SSH servers: sources on a host become reachable when it connects
  useRemoteLive()
  const remoteSig = useRemote((s) =>
    Object.values(s.status)
      .map((x) => `${x.id}:${x.state}`)
      .sort()
      .join('|'),
  )
  useEffect(() => {
    if (!useData.getState().sourcesLoaded) return
    void st()
      .loadSources()
      .then(() => {
        // a failed attempt while the server was down shouldn't stick once it's up
        const { status } = useRemote.getState()
        const conn = { ...useData.getState().conn }
        let changed = false
        for (const src of useData.getState().sources) {
          if (src.hostId && status[src.hostId]?.state === 'connected' && conn[src.id]?.status === 'error') {
            conn[src.id] = { status: 'idle' }
            changed = true
          }
        }
        if (changed) useData.setState({ conn })
      })
  }, [remoteSig, st])

  // deep link: /data?host=<id> (Servers → "Databases") shows only that server
  const hostParam = params.get('host')
  useEffect(() => {
    if (!hostParam) return
    st().setHostFilter(hostParam)
    if (treeHidden) setTreeHidden(false)
    setParams(
      (p) => {
        p.delete('host')
        return p
      },
      { replace: true },
    )
  }, [hostParam, setParams, st, treeHidden])

  // deep link: /data?source=<id> (Containers / Connections "Open in Explorer")
  const sourceParam = params.get('source')
  useEffect(() => {
    if (!sourceParam || !loaded) return
    const src = sources.find((s) => s.id === sourceParam)
    setParams(
      (p) => {
        p.delete('source')
        return p
      },
      { replace: true },
    )
    if (!src) {
      notify('warn', 'Source not found in the Explorer', `${sourceParam} — try Rescan (is the container running?)`)
      return
    }
    if (treeHidden) setTreeHidden(false)
    // a "this server only" filter from an earlier visit would hide the source we were sent to
    const filter = st().hostFilter
    if (filter && src.hostId !== filter) st().setHostFilter(null)
    const key = nodeKey.source(src.id)
    st().select(key)
    st().setReveal(key)
    if (src.status !== 'stopped') {
      st().setExpanded(key, true)
      void st().loadDatabases(src.id)
      openServer(src)
    } else openServer(src)
  }, [sourceParam, loaded, sources, setParams, st, treeHidden])

  useEffect(() => writeJson(TREE_KEY, treeHidden), [treeHidden])

  const addSqlite = useCallback(async () => {
    try {
      const src = await api.dataAddSqlite()
      if (!src) return
      await st().loadSources()
      st().setExpanded(nodeKey.source(src.id), true)
      void st().loadDatabases(src.id)
      st().setReveal(nodeKey.source(src.id))
      notify('success', 'SQLite file added', src.filePath ?? src.name)
    } catch (e) {
      notify('error', 'Could not add the SQLite file', errMsg(e))
    }
  }, [st])

  // workspace shortcuts
  useEffect(() => {
    function onKey(e: KeyboardEvent) {
      if (document.querySelector('[role="alertdialog"], [data-data-dialog]')) return
      const mod = e.ctrlKey || e.metaKey
      if (!mod) return
      const s = st()
      const key = e.key.toLowerCase()
      if (key === 'w' && !e.shiftKey) {
        e.preventDefault()
        const id = s.active
        if (id) void confirmCloseTabs([id]).then((ok) => ok && st().closeTab(id))
      } else if (key === 't' && !e.shiftKey) {
        e.preventDefault()
        const cur = s.tabs.find((t) => t.id === s.active)
        const src =
          s.sources.find((x) => x.id === cur?.sourceId && engineMeta(x.engine).sql) ??
          s.sources.find((x) => engineMeta(x.engine).sql && s.conn[x.id]?.status === 'connected') ??
          s.sources.find((x) => engineMeta(x.engine).sql && x.status === 'running')
        if (src) void newQuery(src, cur && 'database' in cur && typeof cur.database === 'string' ? cur.database : undefined)
      } else if (e.key === 'PageDown' || e.key === 'PageUp' || e.key === 'Tab') {
        if (!s.tabs.length) return
        e.preventDefault()
        const i = Math.max(0, s.tabs.findIndex((t) => t.id === s.active))
        const dir = e.key === 'PageUp' || (e.key === 'Tab' && e.shiftKey) ? -1 : 1
        s.setActive(s.tabs[(i + dir + s.tabs.length) % s.tabs.length].id)
      } else if (key === 'b' && !e.shiftKey) {
        e.preventDefault()
        setTreeHidden((h) => !h)
      }
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [st])

  const running = sources.filter((s) => s.status !== 'stopped').length
  const connected = Object.values(conn).filter((c) => c.status === 'connected').length

  return (
    <div className="flex h-full min-h-0 flex-col">
      <header className="flex shrink-0 flex-wrap items-center gap-x-4 gap-y-1 border-b border-edge px-5 py-3">
        <div className="min-w-0">
          <h2 className="flex items-center gap-2.5 text-lg font-bold text-white">
            <DatabaseZap size={19} className="text-accent" /> Data Explorer
            {!isElectron && (
              <span className="net-chip border-amber-500/30 bg-amber-500/10 text-amber-400" title="Browser preview — simulated databases">
                Preview data
              </span>
            )}
          </h2>
          <p className="text-xs text-slate-500">Browse, query and edit every database — Docker containers, local services, saved connections and SQLite files.</p>
        </div>
        <div className="ml-auto flex items-center gap-3 text-xs text-slate-500 tabular-nums">
          {loaded && (
            <>
              <span>
                <span className="font-semibold text-slate-200">{sources.length}</span> sources
              </span>
              <span className="h-3 w-px bg-edge" />
              <span>
                <span className="font-semibold text-slate-200">{running}</span> running
              </span>
              <span className="h-3 w-px bg-edge" />
              <span className="flex items-center gap-1.5">
                <span className={`h-1.5 w-1.5 rounded-full ${connected ? 'bg-emerald-400' : 'bg-slate-600'}`} />
                <span className="font-semibold text-slate-200">{connected}</span> connected
              </span>
            </>
          )}
        </div>
      </header>

      <div className="flex min-h-0 flex-1">
        {!treeHidden && (
          <>
            <aside className="flex min-h-0 shrink-0 flex-col bg-panel2/40" style={{ width: split.size }} aria-label="Sources">
              <SourceTree />
            </aside>
            <SplitHandle onPointerDown={split.onPointerDown} onKeyDown={split.onKeyDown} dragging={split.dragging} label="Resize source tree" value={Math.round(split.size)} />
          </>
        )}
        <section ref={workspaceRef} className="flex min-w-0 flex-1 flex-col" aria-label="Workspace">
          <div className="flex shrink-0 items-stretch">
            <IconBtn
              label={treeHidden ? 'Show sources (Ctrl+B)' : 'Hide sources (Ctrl+B)'}
              onClick={() => setTreeHidden((h) => !h)}
              className="!h-[34px] !w-9 !rounded-none border-r border-b border-edge"
            >
              {treeHidden ? <PanelLeftOpen size={15} /> : <PanelLeftClose size={15} />}
            </IconBtn>
            <div className="min-w-0 flex-1">
              <TabStrip />
            </div>
          </div>
          <div className="relative min-h-0 flex-1">
            {tabs.length === 0 && <WelcomePanel onAddSqlite={() => void addSqlite()} />}
            {tabs.map((t) => (
              <div key={t.id} className="absolute inset-0 overflow-hidden" hidden={t.id !== active} role="tabpanel">
                <PanelBoundary tabId={t.id}>
                  <TabContent tab={t} visible={t.id === active} />
                </PanelBoundary>
              </div>
            ))}
          </div>
        </section>
      </div>
      <CredentialsDialog />
      <FlashHost />
    </div>
  )
}
