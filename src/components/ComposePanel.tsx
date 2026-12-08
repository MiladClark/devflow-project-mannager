import { useEffect, useState } from 'react'
import { Play, Square, RotateCcw, RefreshCw, Loader2, Container, ScrollText, AlertTriangle } from 'lucide-react'
import { api } from '../lib/ipc'
import { notify } from '../state/notifications'
import { LogViewer } from './LogViewer'
import type { ComposeStatus, LogLine } from '../shared/types'
import { useEntitlements } from '../lib/entitlements'
import { UpgradePrompt } from './UpgradePrompt'

/** Compose stacks run on Docker, so they come with the Containers feature (Pro). */
export function ComposePanel({ projectId }: { projectId: string }) {
  const ent = useEntitlements()
  if (!ent.loaded) return null
  if (!ent.containers) {
    return <UpgradePrompt message="Running this project's compose stack needs Containers, which comes with DevFlow Pro." />
  }
  return <ComposeStack projectId={projectId} />
}

function ComposeStack({ projectId }: { projectId: string }) {
  const [file, setFile] = useState<string | null>(null)
  const [status, setStatus] = useState<ComposeStatus | null>(null)
  const [busy, setBusy] = useState<string | null>(null)
  const [logs, setLogs] = useState<LogLine[]>([])

  async function refresh() {
    try {
      const f = await api.composeDetect(projectId)
      setFile(f)
      if (f) setStatus(await api.composePs(projectId))
      else setStatus(null)
    } catch (e) {
      notify('error', 'Could not read the compose stack', e instanceof Error ? e.message : String(e))
    }
  }

  async function manualRefresh() {
    setBusy('refresh')
    try {
      await refresh()
    } finally {
      setBusy(null)
    }
  }

  useEffect(() => {
    void refresh()
    return api.onComposeLog((line) => {
      const l = line as LogLine
      setLogs((prev) => [...prev.slice(-500), l])
    })
  }, [projectId])

  async function act(kind: 'up' | 'down' | 'restart' | 'logs', service?: string) {
    const key = service ? `${kind}:${service}` : kind
    setBusy(key)
    try {
      if (kind === 'up') {
        const res = await api.composeUp(projectId)
        if (!res.ok) notify('error', 'Compose up failed', res.error)
        else notify('success', 'Stack started', file ?? 'docker compose')
      } else if (kind === 'down') {
        const res = await api.composeDown(projectId)
        if (!res.ok) notify('error', 'Compose down failed', res.error)
        else notify('info', 'Stack stopped', file ?? 'docker compose')
      } else if (kind === 'restart') {
        const res = await api.composeRestart(projectId, service)
        if (!res.ok) notify('error', 'Compose restart failed', res.error)
        else notify('success', service ? `Restarted ${service}` : 'Stack restarted', file ?? 'docker compose')
      } else {
        const res = await api.composeLogs(projectId, service)
        if (!res.ok && res.error) notify('error', 'Could not fetch logs', res.error)
      }
    } catch (e) {
      notify('error', `Compose ${kind} failed`, e instanceof Error ? e.message : String(e))
    } finally {
      setBusy(null)
    }
    if (kind !== 'logs') await refresh()
  }

  if (!file) {
    return (
      <p className="text-sm text-slate-500">
        No docker-compose.yml or compose.yml found in this project root.
      </p>
    )
  }

  return (
    <div className="flex flex-col gap-4">
      <div className="flex flex-wrap items-center gap-2">
        <span className="flex items-center gap-2 text-sm text-slate-400">
          <Container size={15} className="text-accent" />
          <span className="font-mono text-slate-200">{file}</span>
          {status?.running && <span className="rounded-full bg-emerald-500/15 px-2 py-0.5 text-xs text-emerald-400">running</span>}
          {status && !status.running && !status.error && (
            <span className="rounded-full bg-slate-700/40 px-2 py-0.5 text-xs text-slate-400">stopped</span>
          )}
        </span>
        <div className="ml-auto flex flex-wrap gap-2">
          <button
            type="button"
            disabled={!!busy}
            onClick={() => void act('up')}
            className="flex items-center gap-1.5 rounded-lg border border-edge px-3 py-1.5 text-xs font-medium text-slate-300 hover:border-accent/50 disabled:opacity-40"
          >
            {busy === 'up' ? <Loader2 size={13} className="animate-spin" /> : <Play size={13} />} Up
          </button>
          <button
            type="button"
            disabled={!!busy}
            onClick={() => void act('restart')}
            className="flex items-center gap-1.5 rounded-lg border border-edge px-3 py-1.5 text-xs font-medium text-slate-300 hover:border-accent/50 disabled:opacity-40"
          >
            {busy === 'restart' ? <Loader2 size={13} className="animate-spin" /> : <RotateCcw size={13} />} Restart
          </button>
          <button
            type="button"
            disabled={!!busy}
            onClick={() => void act('down')}
            className="flex items-center gap-1.5 rounded-lg border border-edge px-3 py-1.5 text-xs font-medium text-slate-300 hover:border-accent/50 disabled:opacity-40"
          >
            {busy === 'down' ? <Loader2 size={13} className="animate-spin" /> : <Square size={13} />} Down
          </button>
          <button
            type="button"
            disabled={!!busy}
            onClick={() => void act('logs')}
            className="flex items-center gap-1.5 rounded-lg border border-edge px-3 py-1.5 text-xs font-medium text-slate-300 hover:border-accent/50 disabled:opacity-40"
          >
            {busy === 'logs' ? <Loader2 size={13} className="animate-spin" /> : <ScrollText size={13} />} Logs
          </button>
          <button
            type="button"
            disabled={!!busy}
            onClick={() => void manualRefresh()}
            className="flex items-center gap-1.5 rounded-lg border border-edge px-3 py-1.5 text-xs text-slate-400 hover:border-accent/50 disabled:opacity-40"
          >
            <RefreshCw size={13} className={busy === 'refresh' ? 'animate-spin' : ''} /> Refresh
          </button>
        </div>
      </div>

      {status?.error && (
        <p className="flex items-start gap-2 rounded-lg border border-amber-500/40 bg-amber-500/10 px-3 py-2 text-xs text-amber-300">
          <AlertTriangle size={13} className="mt-0.5 shrink-0" /> {status.error}
        </p>
      )}

      {status && status.services.length > 0 ? (
        <div className="overflow-hidden rounded-xl border border-edge">
          <table className="w-full text-left text-sm">
            <thead className="bg-panel2 text-xs tracking-wider text-slate-500 uppercase">
              <tr>
                <th className="px-4 py-2 font-semibold">Service</th>
                <th className="px-4 py-2 font-semibold">State</th>
                <th className="px-4 py-2 font-semibold">Ports</th>
                <th className="px-4 py-2 text-right font-semibold">Actions</th>
              </tr>
            </thead>
            <tbody>
              {status.services.map((s) => {
                const isUp = s.state.toLowerCase().includes('running')
                return (
                  <tr key={s.name} className="border-t border-edge bg-panel">
                    <td className="px-4 py-2.5 font-medium text-white">{s.name}</td>
                    <td className="px-4 py-2.5">
                      <span className={`text-xs ${isUp ? 'text-emerald-400' : 'text-slate-400'}`}>{s.state}</span>
                    </td>
                    <td className="select-text px-4 py-2.5 font-mono text-xs text-slate-400">{s.ports || '—'}</td>
                    <td className="px-4 py-2.5 text-right">
                      <div className="inline-flex items-center gap-1.5">
                        <button
                          type="button"
                          disabled={!!busy}
                          onClick={() => void act('restart', s.name)}
                          title={`Restart ${s.name}`}
                          className="rounded-md border border-edge px-2 py-1 text-xs text-slate-300 hover:border-accent/50 disabled:opacity-40"
                        >
                          {busy === `restart:${s.name}` ? <Loader2 size={11} className="animate-spin" /> : 'Restart'}
                        </button>
                        <button
                          type="button"
                          disabled={!!busy}
                          onClick={() => void act('logs', s.name)}
                          title={`Fetch recent logs for ${s.name}`}
                          className="rounded-md border border-edge px-2 py-1 text-xs text-slate-400 hover:border-accent/50 hover:text-slate-200 disabled:opacity-40"
                        >
                          {busy === `logs:${s.name}` ? <Loader2 size={11} className="animate-spin" /> : 'Logs'}
                        </button>
                      </div>
                    </td>
                  </tr>
                )
              })}
            </tbody>
          </table>
        </div>
      ) : (
        status &&
        !status.error && (
          <p className="rounded-xl border border-dashed border-edge p-6 text-center text-sm text-slate-500">
            No containers running for this compose stack. Click <b className="text-slate-300">Up</b> to start services.
          </p>
        )
      )}

      {logs.length > 0 && <LogViewer lines={logs} onClear={() => setLogs([])} height="h-56" />}
    </div>
  )
}
