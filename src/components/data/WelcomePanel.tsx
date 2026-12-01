import { useMemo } from 'react'
import { Code2, History, Play, Plug, Server, SquareTerminal, DatabaseZap, FilePlus2, RefreshCw } from 'lucide-react'
import { useData, useLibrary } from '../../state/data'
import { engineMeta, fmtAgo } from '../../lib/data-format'
import type { DataSource } from '../../shared/data'
import { EngineLogo } from './EngineLogo'
import { Btn, Kbd, SectionLabel } from './ui'
import { newQuery, openServer, openShell, startSource } from './actions'

const ORIGIN: Record<DataSource['origin'], string> = { docker: 'Docker', service: 'Service', connection: 'Connection', file: 'SQLite file', remote: 'Remote server' }

/** Start view when no tab is open: every source at a glance + recent queries. */
export function WelcomePanel({ onAddSqlite }: { onAddSqlite: () => void }) {
  const sources = useData((s) => s.sources)
  const conn = useData((s) => s.conn)
  const loaded = useData((s) => s.sourcesLoaded)
  const history = useLibrary((s) => s.history)
  const running = sources.filter((s) => s.status !== 'stopped').length
  const connected = sources.filter((s) => conn[s.id]?.status === 'connected').length
  const sorted = useMemo(() => [...sources].sort((a, b) => Number(b.status !== 'stopped') - Number(a.status !== 'stopped') || a.name.localeCompare(b.name)), [sources])

  return (
    <div className="h-full overflow-y-auto">
      <div className="mx-auto flex max-w-5xl flex-col gap-6 p-6 pb-12">
        <div className="flex flex-wrap items-end justify-between gap-4">
          <div>
            <h2 className="flex items-center gap-2 text-lg font-semibold text-white">
              <DatabaseZap size={19} className="text-accent" /> Every database on this machine
            </h2>
            <p className="mt-1 text-sm text-slate-500">
              {loaded ? (
                <>
                  {sources.length} source{sources.length === 1 ? '' : 's'} · {running} running · {connected} connected
                </>
              ) : (
                'Discovering sources…'
              )}
            </p>
          </div>
          <div className="flex gap-2">
            <Btn variant="secondary" size="sm" icon={<FilePlus2 size={13} />} onClick={onAddSqlite}>
              Add SQLite file
            </Btn>
            <Btn variant="secondary" size="sm" icon={<RefreshCw size={13} />} onClick={() => void useData.getState().loadSources({ rescan: true })}>
              Rescan
            </Btn>
          </div>
        </div>

        <div className="grid gap-3 md:grid-cols-2 xl:grid-cols-3">
          {!loaded &&
            [0, 1, 2].map((i) => <div key={i} className="skeleton h-[7.5rem] rounded-xl" />)}
          {sorted.map((s) => {
            const meta = engineMeta(s.engine)
            const stopped = s.status === 'stopped'
            const c = conn[s.id]?.status
            return (
              <div key={s.id} className={`lift flex flex-col rounded-xl border border-edge bg-panel p-4 ${stopped ? 'opacity-80' : ''}`}>
                <div className="flex items-start gap-3">
                  <EngineLogo engine={s.engine} size={34} muted={stopped} />
                  <div className="min-w-0 flex-1">
                    <p className="truncate text-sm font-semibold text-white">{s.name}</p>
                    <p className="truncate text-xs text-slate-500">
                      {meta.label}
                      {s.version ? ` ${s.version}` : ''} · {ORIGIN[s.origin]}
                    </p>
                  </div>
                  <span
                    className={`mt-1 flex items-center gap-1 text-[11px] ${c === 'connected' ? 'text-emerald-400' : stopped ? 'text-slate-500' : 'text-slate-400'}`}
                  >
                    <span className={`h-1.5 w-1.5 rounded-full ${c === 'connected' ? 'bg-emerald-400' : stopped ? 'bg-slate-600' : 'bg-emerald-400/50'}`} />
                    {c === 'connected' ? 'connected' : s.status}
                  </span>
                </div>
                <div className="mt-auto flex flex-wrap gap-1.5 pt-3">
                  {stopped ? (
                    s.canStart ? (
                      <Btn variant="success-soft" size="xs" icon={<Play size={12} />} onClick={() => void startSource(s)}>
                        Start
                      </Btn>
                    ) : (
                      <span className="text-[11px] text-slate-500">Not running</span>
                    )
                  ) : (
                    <>
                      <Btn variant="secondary" size="xs" icon={<Server size={12} />} onClick={() => openServer(s)}>
                        Overview
                      </Btn>
                      {meta.sql && (
                        <Btn variant="secondary" size="xs" icon={<Code2 size={12} />} onClick={() => void newQuery(s)}>
                          Query
                        </Btn>
                      )}
                      <Btn variant="ghost" size="xs" icon={<SquareTerminal size={12} />} onClick={() => void openShell(s, s.database)}>
                        Shell
                      </Btn>
                    </>
                  )}
                </div>
              </div>
            )
          })}
          {loaded && !sources.length && (
            <div className="col-span-full rounded-xl border border-dashed border-edge p-8 text-center text-sm text-slate-500">
              <Plug size={24} className="mx-auto mb-2 text-slate-600" />
              No databases found yet. Start a database container, install MySQL/PostgreSQL, save a connection or add a SQLite file.
            </div>
          )}
        </div>

        {history.length > 0 && (
          <section>
            <SectionLabel className="mb-2 flex items-center gap-1.5">
              <History size={12} /> Recent queries
            </SectionLabel>
            <div className="overflow-hidden rounded-xl border border-edge bg-panel">
              {history.slice(0, 6).map((h) => {
                const src = sources.find((s) => s.id === h.sourceId)
                return (
                  <button
                    key={h.id}
                    type="button"
                    disabled={!src}
                    onClick={() => src && void newQuery(src, h.database, h.sql)}
                    className="net-row flex w-full items-center gap-3 border-b border-edge/60 px-4 py-2 text-left last:border-0 disabled:opacity-50"
                  >
                    {src ? <EngineLogo engine={src.engine} size={20} /> : <Code2 size={14} className="text-slate-500" />}
                    <span className="min-w-0 flex-1 truncate font-mono text-xs text-slate-300">{h.sql.replace(/\s+/g, ' ')}</span>
                    <span className="shrink-0 text-[11px] text-slate-500">
                      {h.sourceName} · {h.database} · {fmtAgo(h.ts)}
                    </span>
                  </button>
                )
              })}
            </div>
          </section>
        )}

        <section className="grid gap-x-8 gap-y-1.5 rounded-xl border border-edge bg-panel2/40 p-4 text-xs text-slate-500 sm:grid-cols-2">
          <span><Kbd>Ctrl</Kbd> + <Kbd>Enter</Kbd> run query</span>
          <span><Kbd>Ctrl</Kbd> + <Kbd>Shift</Kbd> + <Kbd>Enter</Kbd> run selection / statement</span>
          <span><Kbd>Ctrl</Kbd> + <Kbd>T</Kbd> new query on the current source</span>
          <span><Kbd>Ctrl</Kbd> + <Kbd>W</Kbd> close tab · middle-click a tab</span>
          <span><Kbd>Ctrl</Kbd> + <Kbd>PgUp</Kbd>/<Kbd>PgDn</Kbd> switch tabs</span>
          <span><Kbd>Ctrl</Kbd> + <Kbd>S</Kbd> apply edits / save snippet</span>
        </section>
      </div>
    </div>
  )
}
