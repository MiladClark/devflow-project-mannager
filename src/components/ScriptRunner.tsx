import { useCallback, useEffect, useMemo, useState } from 'react'
import { Play, Square, Loader2, Pin, TerminalSquare, RefreshCw, Search } from 'lucide-react'
import { api } from '../lib/ipc'
import { notify } from '../state/notifications'
import { useApp } from '../state/store'
import type { Project, ProjectScript } from '../shared/types'

const MAX_PINS = 3

export function ScriptRunner({
  project,
  onRunInTerminal,
  onOpenLogs,
}: {
  project: Project
  onRunInTerminal?: (command: string) => void
  onOpenLogs?: () => void
}) {
  const [scripts, setScripts] = useState<ProjectScript[]>([])
  const [loading, setLoading] = useState(false)
  const [busy, setBusy] = useState<string | null>(null)
  const [filter, setFilter] = useState('')
  const refreshProjects = useApp((s) => s.refreshProjects)
  const rt = useApp((s) => s.runtime[project.id])
  const pinned = useMemo(() => new Set(project.pinnedScripts ?? []), [project.pinnedScripts])

  const load = useCallback(async () => {
    setLoading(true)
    try {
      setScripts(await api.listScripts(project.id))
    } finally {
      setLoading(false)
    }
  }, [project.id])

  useEffect(() => {
    void load()
  }, [load, project.path])

  const devRunning = rt?.status === 'running' || rt?.status === 'starting'
  const scriptRunning = rt?.status === 'building'

  async function run(name: string) {
    setBusy(name)
    const res = await api.runScript(project.id, name)
    setBusy(null)
    if (!res.ok && res.error) notify('error', `Script: ${name}`, res.error)
    else {
      notify('info', `Running ${name}`, 'See Logs tab for output.')
      onOpenLogs?.()
    }
  }

  async function stopRunning() {
    const res = await api.stopProject(project.id)
    if (!res.ok && res.error) notify('error', 'Stop failed', res.error)
  }

  async function togglePin(name: string) {
    const cur = project.pinnedScripts ?? []
    const next = cur.includes(name)
      ? cur.filter((s) => s !== name)
      : cur.length < MAX_PINS
        ? [...cur, name]
        : cur
    if (next === cur) {
      notify('warn', `Up to ${MAX_PINS} scripts can be pinned`, 'Unpin one first to pin another.')
      return
    }
    await api.updateProject(project.id, { pinnedScripts: next.length ? next : undefined })
    await refreshProjects()
  }

  const sorted = useMemo(() => {
    const q = filter.trim().toLowerCase()
    return [...scripts]
      .filter((s) => !q || s.name.toLowerCase().includes(q) || s.command.toLowerCase().includes(q) || (s.body ?? '').toLowerCase().includes(q))
      .sort((a, b) => {
        const ap = pinned.has(a.name) ? 0 : 1
        const bp = pinned.has(b.name) ? 0 : 1
        if (ap !== bp) return ap - bp
        return a.name.localeCompare(b.name)
      })
  }, [scripts, filter, pinned])

  if (!loading && scripts.length === 0) {
    return (
      <div className="flex items-center justify-between rounded-xl border border-dashed border-edge p-6 text-sm text-slate-500">
        <span>No additional scripts found in package.json.</span>
        <button
          type="button"
          onClick={() => void load()}
          className="inline-flex items-center gap-1.5 rounded-lg border border-edge px-3 py-1.5 text-xs text-slate-300 hover:border-accent/50"
        >
          <RefreshCw size={12} /> Refresh
        </button>
      </div>
    )
  }

  return (
    <div className="flex flex-col gap-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <p className="text-sm text-slate-500">
          Run scripts from package.json.
          {devRunning && ' Dev server is running — use Terminal to run scripts alongside it.'}
        </p>
        <div className="flex items-center gap-2">
          {scripts.length > 5 && (
            <div className="relative">
              <Search size={12} className="pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-slate-500" />
              <input
                value={filter}
                onChange={(e) => setFilter(e.target.value)}
                placeholder="Filter scripts..."
                className="w-44 rounded-lg border border-edge bg-bg py-1 pr-2.5 pl-7 text-xs text-slate-200 outline-none focus:border-accent/60"
              />
            </div>
          )}
          {scriptRunning && (
            <button
              type="button"
              onClick={() => void stopRunning()}
              className="inline-flex items-center gap-1.5 rounded-lg bg-rose-500/15 px-3 py-1.5 text-xs font-medium text-rose-400 hover:bg-rose-500/25"
            >
              <Square size={12} /> Stop running script
            </button>
          )}
          <button
            type="button"
            onClick={() => void load()}
            disabled={loading}
            className="inline-flex items-center gap-1.5 rounded-lg border border-edge px-2.5 py-1.5 text-xs text-slate-400 hover:border-accent/50 disabled:opacity-40"
          >
            <RefreshCw size={12} className={loading ? 'animate-spin' : ''} /> Refresh
          </button>
        </div>
      </div>
      <div className="overflow-hidden rounded-xl border border-edge">
        <table className="w-full text-left text-sm">
          <thead className="bg-panel2 text-xs tracking-wider text-slate-500 uppercase">
            <tr>
              <th className="px-4 py-2.5 font-semibold">Script</th>
              <th className="px-4 py-2.5 font-semibold">Command</th>
              <th className="px-4 py-2.5 text-right font-semibold">Actions</th>
            </tr>
          </thead>
          <tbody>
            {sorted.map((s) => (
              <tr key={s.name} className="border-t border-edge bg-panel">
                <td className="px-4 py-3 font-medium text-white">
                  <span className="flex items-center gap-2">
                    <button
                      type="button"
                      onClick={() => void togglePin(s.name)}
                      title={pinned.has(s.name) ? 'Unpin script' : 'Pin script to top'}
                      className={`rounded p-0.5 transition-colors ${
                        pinned.has(s.name) ? 'text-accent' : 'text-slate-600 hover:text-slate-300'
                      }`}
                    >
                      <Pin size={12} />
                    </button>
                    {s.name}
                  </span>
                </td>
                <td className="select-text px-4 py-3 font-mono text-xs text-slate-400">
                  <div>{s.command}</div>
                  {s.body && <div className="mt-0.5 truncate text-[11px] text-slate-500">{s.body}</div>}
                </td>
                <td className="px-4 py-3 text-right">
                  <div className="inline-flex items-center gap-1.5">
                    <button
                      type="button"
                      disabled={!!busy || devRunning || scriptRunning}
                      title={devRunning ? 'Dev server is running — use Terminal button instead' : `Run "${s.command}" in Logs`}
                      onClick={() => void run(s.name)}
                      className="press inline-flex items-center gap-1.5 rounded-lg border border-edge px-3 py-1.5 text-xs font-medium text-slate-300 hover:border-accent/50 disabled:opacity-40"
                    >
                      {busy === s.name ? <Loader2 size={13} className="animate-spin" /> : <Play size={13} />}
                      Run
                    </button>
                    {onRunInTerminal && (
                      <button
                        type="button"
                        onClick={() => onRunInTerminal(s.command)}
                        title={`Run "${s.command}" in integrated Terminal`}
                        className="press inline-flex items-center gap-1.5 rounded-lg border border-edge px-2.5 py-1.5 text-xs text-slate-400 hover:border-accent/50 hover:text-slate-200"
                      >
                        <TerminalSquare size={13} />
                      </button>
                    )}
                  </div>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </div>
  )
}
