import { useEffect, useMemo, useState } from 'react'
import { useParams, useNavigate, useSearchParams } from 'react-router-dom'
import {
  Play,
  Square,
  RotateCcw,
  Package,
  FolderOpen,
  ArrowLeft,
  ExternalLink,
  PackageOpen,
  AlertTriangle,
  Download,
  Wrench,
  Loader2,
  Activity,
} from 'lucide-react'
import { Link } from 'react-router-dom'
import { AreaChart, Area, ResponsiveContainer, YAxis, Tooltip } from 'recharts'
import { useApp } from '../state/store'
import { api } from '../lib/ipc'
import { notify } from '../state/notifications'
import { useBuildNavigation } from '../lib/buildNav'
import { FrameworkIcon } from '../components/FrameworkIcon'
import { StatusBadge } from '../components/StatusBadge'
import { LogViewer } from '../components/LogViewer'
import { formatBytes } from '../lib/format'
import { ProjectSettings } from '../components/ProjectSettings'
import { PortConflict } from '../components/PortConflict'
import { GitPanel } from '../components/GitPanel'
import { EnvEditor } from '../components/EnvEditor'
import { HealthPanel } from '../components/HealthPanel'
import { TerminalTabs } from '../components/TerminalTabs'
import { ScriptRunner } from '../components/ScriptRunner'
import { ComposePanel } from '../components/ComposePanel'
import { OpenInEditorButton } from '../components/OpenInEditorButton'
import { EligibilityDialog } from '../components/build/EligibilityDialog'
import { chartTooltipProps } from '../lib/chart'
import type { PortOwner, StartResult, RunActionResult, BuildIssue, DevProcess } from '../shared/types'

type Tab = 'logs' | 'monitor' | 'terminal' | 'git' | 'env' | 'health' | 'scripts' | 'stack' | 'settings'
const TAB_LABELS: Record<Tab, string> = {
  logs: 'Logs',
  monitor: 'Monitor',
  terminal: 'Terminal',
  git: 'Git',
  env: '.env',
  health: 'Health',
  scripts: 'Scripts',
  stack: 'Stack',
  settings: 'Settings',
}

function formatDuration(ms: number): string {
  const totalSec = Math.max(0, Math.floor(ms / 1000))
  const h = Math.floor(totalSec / 3600)
  const m = Math.floor((totalSec % 3600) / 60)
  const s = totalSec % 60
  if (h > 0) return `${h}h ${m}m ${s}s`
  if (m > 0) return `${m}m ${s}s`
  return `${s}s`
}

export function ProjectDetail() {
  const { id = '' } = useParams()
  const navigate = useNavigate()
  const { projects, runtime, logs, projectStats, projectHistory, loadLogs } = useApp()
  const [params, setParams] = useSearchParams()
  const [tab, setTab] = useState<Tab>('logs')
  // `?tab=env` (e.g. from Connections → "Open in the .env tab") opens that tab once
  const wantedTab = params.get('tab')
  useEffect(() => {
    if (!wantedTab) return
    if (wantedTab in TAB_LABELS) setTab(wantedTab as Tab)
    // drop only ?tab — search results also carry ?focus=<field> for useFocusTarget
    setParams(
      (cur) => {
        const next = new URLSearchParams(cur)
        next.delete('tab')
        return next
      },
      { replace: true },
    )
  }, [wantedTab, setParams])
  const [hasCompose, setHasCompose] = useState(false)
  const [actionError, setActionError] = useState('')
  const [portConflict, setPortConflict] = useState<PortOwner | null>(null)
  const [buildIssue, setBuildIssue] = useState<BuildIssue | null>(null)
  const [installing, setInstalling] = useState(false)
  const [pendingTermCmd, setPendingTermCmd] = useState<string | null>(null)
  const [now, setNow] = useState(() => Date.now())
  const [projectProcs, setProjectProcs] = useState<DevProcess[]>([])
  const { openBuild, checkingId, dialog, closeDialog } = useBuildNavigation()

  const project = projects.find((p) => p.id === id)
  const rt = runtime[id] ?? { status: 'stopped' as const }
  const busy = rt.status === 'running' || rt.status === 'starting' || rt.status === 'building'
  const stats = projectStats[id]
  const history = projectHistory[id] ?? []

  useEffect(() => {
    if (id) loadLogs(id)
    if (id) api.composeDetect(id).then((f) => setHasCompose(!!f))
  }, [id, loadLogs])

  // Live uptime ticker while viewing the Monitor tab for a running project
  useEffect(() => {
    if (tab !== 'monitor' || !busy || !rt.startedAt) return
    setNow(Date.now())
    const timer = setInterval(() => setNow(Date.now()), 1000)
    return () => clearInterval(timer)
  }, [tab, busy, rt.startedAt])

  // Live process tree polling for the Monitor tab
  useEffect(() => {
    if (tab !== 'monitor' || !busy || !id) {
      setProjectProcs([])
      return
    }
    let alive = true
    const poll = () => {
      void api
        .getDevProcesses()
        .then((snap) => {
          if (!alive) return
          const mine = snap.processes
            .filter((p) => p.managedProjectId === id)
            .sort((a, b) => b.mem - a.mem || b.cpu - a.cpu)
          setProjectProcs(mine)
        })
        .catch(() => {
          /* ignore transient poll error */
        })
    }
    poll()
    const timer = setInterval(poll, 3000)
    return () => {
      alive = false
      clearInterval(timer)
    }
  }, [tab, busy, id])

  const monitorSummary = useMemo(() => {
    if (history.length === 0) return { peakMem: 0, avgCpu: 0 }
    let peakMem = 0
    let cpuSum = 0
    for (const h of history) {
      if (h.mem > peakMem) peakMem = h.mem
      cpuSum += h.cpu
    }
    return { peakMem, avgCpu: cpuSum / history.length }
  }, [history])

  if (!project) {
    return (
      <div className="p-6">
        <p className="text-slate-400">Project not found.</p>
      </div>
    )
  }

  const tabs: Tab[] = ['logs', 'monitor', 'terminal', 'git', 'env', 'health', 'scripts']
  if (hasCompose) tabs.push('stack')
  tabs.push('settings')

  async function act(fn: () => Promise<StartResult | RunActionResult>) {
    setActionError('')
    setPortConflict(null)
    setBuildIssue(null)
    const res = await fn()
    if (!res.ok) {
      if ('portConflict' in res && res.portConflict) setPortConflict(res.portConflict)
      else if ('issue' in res && res.issue) setBuildIssue(res.issue)
      else if (res.error) setActionError(res.error)
    }
  }

  async function runInstallDeps() {
    setInstalling(true)
    setBuildIssue(null)
    const res = await api.installDeps(id)
    setInstalling(false)
    if (res.ok) notify('success', 'Dependencies installed', project!.name)
    else {
      setActionError(res.error ?? 'Install failed')
      notify('error', 'Install failed', res.error)
    }
  }

  return (
    <div className="flex flex-col gap-4 p-6">
      <button onClick={() => navigate(-1)} className="flex w-fit items-center gap-1 text-sm text-slate-500 hover:text-slate-300">
        <ArrowLeft size={14} /> Back
      </button>

      <div className="flex items-center gap-4">
        <FrameworkIcon framework={project.framework} size={11} />
        <div className="min-w-0">
          <h2 className="text-2xl font-bold text-white">{project.name}</h2>
          <p className="truncate text-sm text-slate-500">
            {project.path} · {project.frameworks.join(' + ')}
            {project.nodeVersion && (
              <span className="ml-2 rounded-md border border-edge px-1.5 py-0.5 text-[10px] text-slate-400">
                Node {project.nodeVersion}
              </span>
            )}
          </p>
        </div>
        <div className="ml-auto flex items-center gap-3">
          <StatusBadge status={rt.status} />
          {rt.url && (
            <button onClick={() => api.openExternal(rt.url!)} className="flex items-center gap-1 text-sm text-accent hover:underline">
              {rt.url} <ExternalLink size={13} />
            </button>
          )}
        </div>
      </div>

      <div className="flex gap-2">
        {busy ? (
          <>
            <button
              onClick={() => act(() => api.stopProject(id))}
              className="flex items-center gap-2 rounded-lg bg-rose-500/15 px-4 py-2 text-sm font-semibold text-rose-400 hover:bg-rose-500/25"
            >
              <Square size={15} /> Stop
            </button>
            {rt.status !== 'building' && (
              <button
                onClick={() => act(() => api.restartProject(id))}
                className="flex items-center gap-2 rounded-lg bg-amber-500/15 px-4 py-2 text-sm font-semibold text-amber-400 hover:bg-amber-500/25"
              >
                <RotateCcw size={15} /> Restart
              </button>
            )}
          </>
        ) : (
          <>
            <button
              onClick={() => act(() => api.startProject(id))}
              className="flex items-center gap-2 rounded-lg bg-emerald-500/15 px-4 py-2 text-sm font-semibold text-emerald-400 hover:bg-emerald-500/25 disabled:opacity-40"
            >
              <Play size={15} /> Start
            </button>
          </>
        )}
        <button
          onClick={() => void openBuild(project)}
          disabled={checkingId === project.id}
          className="flex items-center gap-2 rounded-lg border border-edge px-4 py-2 text-sm text-slate-300 hover:border-accent/50 disabled:opacity-40"
        >
          <Package size={15} /> Build & Setup
        </button>
        <OpenInEditorButton projectId={id} />
        <button
          onClick={() => api.openFolder(id)}
          className="flex items-center gap-2 rounded-lg border border-edge px-4 py-2 text-sm text-slate-300 hover:border-accent/50"
        >
          <FolderOpen size={15} /> Open Folder
        </button>
        <button
          onClick={() => api.openOutput(id)}
          title={`Build output: ${project.path}\\${project.outputDir}`}
          className="flex items-center gap-2 rounded-lg border border-edge px-4 py-2 text-sm text-slate-300 hover:border-accent/50"
        >
          <PackageOpen size={15} /> Output Folder
          <span className="select-text font-mono text-xs text-slate-500">{project.outputDir}</span>
        </button>
      </div>

      {actionError && (
        <div className="rounded-lg border border-rose-500/40 bg-rose-500/10 px-4 py-2 text-sm text-rose-300">{actionError}</div>
      )}
      {portConflict && (
        <PortConflict
          owner={portConflict}
          projectName={project.name}
          onResolved={() => act(() => api.startProject(id))}
          onDismiss={() => setPortConflict(null)}
          onError={(msg) => {
            setPortConflict(null)
            setActionError(msg)
          }}
        />
      )}
      {buildIssue && (
        <div className="flex flex-wrap items-center gap-3 rounded-lg border border-amber-500/40 bg-amber-500/5 px-4 py-3 text-sm text-slate-300">
          <AlertTriangle size={16} className="shrink-0 text-amber-300" />
          <span className="min-w-0 flex-1">{buildIssue.message}</span>
          {buildIssue.canInstallDeps && (
            <button
              onClick={runInstallDeps}
              disabled={installing}
              className="flex shrink-0 items-center gap-2 rounded-lg bg-accent px-4 py-2 text-sm font-semibold text-accent-fg hover:bg-cyan-300 disabled:opacity-50"
            >
              {installing ? <Loader2 size={14} className="animate-spin" /> : <Download size={14} />}
              {installing ? 'Installing...' : `Install dependencies`}
            </button>
          )}
          {buildIssue.toolId && (
            <Link
              to="/tools"
              className="flex shrink-0 items-center gap-2 rounded-lg border border-edge px-4 py-2 text-sm text-slate-300 hover:border-accent/50"
            >
              <Wrench size={14} /> Install {buildIssue.toolId} in App and Tools
            </Link>
          )}
        </div>
      )}
      {dialog && <EligibilityDialog project={dialog.project} eligibility={dialog.eligibility} onClose={closeDialog} />}

      <div className="flex gap-1 border-b border-edge">
        {tabs.map((t) => (
          <button
            key={t}
            onClick={() => setTab(t)}
            className={`px-4 py-2 text-sm font-medium ${
              tab === t ? 'border-b-2 border-accent text-white' : 'text-slate-500 hover:text-slate-300'
            }`}
          >
            {TAB_LABELS[t]}
          </button>
        ))}
      </div>

      {tab === 'logs' && (
        <LogViewer
          lines={logs[id] ?? []}
          onClear={() => api.clearLogs(id).then(() => loadLogs(id))}
          onInput={
            busy
              ? (data) => {
                  const normalized = data.endsWith('\r') ? `${data.slice(0, -1)}\n` : data
                  void api.runnerSendInput(id, normalized)
                }
              : undefined
          }
          inputPlaceholder="Send input to running process (e.g. y)..."
          height="h-[28rem]"
        />
      )}

      {tab === 'terminal' && (
        <TerminalTabs
          projectId={id}
          cwd={project.path}
          pendingCommand={pendingTermCmd}
          onCommandConsumed={() => setPendingTermCmd(null)}
        />
      )}

      {tab === 'git' && <GitPanel projectId={id} />}

      {tab === 'env' && <EnvEditor projectId={id} />}

      {tab === 'health' && <HealthPanel projectId={id} />}

      {tab === 'scripts' && (
        <ScriptRunner
          project={project}
          onRunInTerminal={(cmd) => {
            setPendingTermCmd(cmd)
            setTab('terminal')
          }}
          onOpenLogs={() => setTab('logs')}
        />
      )}

      {tab === 'stack' && hasCompose && <ComposePanel projectId={id} />}

      {tab === 'monitor' && (
        <div className="flex flex-col gap-4">
          <div className="grid grid-cols-2 gap-3 sm:grid-cols-4">
            <div className="rounded-xl border border-edge bg-panel px-4 py-3">
              <p className="text-[11px] text-slate-500">Process</p>
              <p className="mt-0.5 font-mono text-sm font-semibold text-white">
                {busy && rt.pid ? `PID ${rt.pid}` : rt.status}
              </p>
            </div>
            <div className="rounded-xl border border-edge bg-panel px-4 py-3">
              <p className="text-[11px] text-slate-500">Port / URL</p>
              {rt.url ? (
                <button
                  onClick={() => api.openExternal(rt.url!)}
                  className="mt-0.5 flex max-w-full items-center gap-1 truncate font-mono text-sm font-semibold text-accent hover:underline"
                >
                  <span className="truncate">{rt.port ? `:${rt.port}` : rt.url}</span>
                  <ExternalLink size={12} className="shrink-0" />
                </button>
              ) : (
                <p className="mt-0.5 font-mono text-sm font-semibold text-white">
                  {rt.port ? `:${rt.port}` : project.preferredPort ? `:${project.preferredPort}` : '--'}
                </p>
              )}
            </div>
            <div className="rounded-xl border border-edge bg-panel px-4 py-3">
              <p className="text-[11px] text-slate-500">Uptime</p>
              <p className="mt-0.5 font-mono text-sm font-semibold text-white">
                {busy && rt.startedAt ? formatDuration(now - rt.startedAt) : '--'}
              </p>
            </div>
            <div className="rounded-xl border border-edge bg-panel px-4 py-3">
              <p className="text-[11px] text-slate-500">Peak Memory · Avg CPU</p>
              <p className="mt-0.5 font-mono text-sm font-semibold text-white">
                {history.length > 0 ? `${formatBytes(monitorSummary.peakMem)} · ${monitorSummary.avgCpu.toFixed(1)}%` : '--'}
              </p>
            </div>
          </div>

          <div className="grid grid-cols-2 gap-4">
            <div className="rounded-xl border border-edge bg-panel p-4">
              <div className="flex items-center justify-between text-sm">
                <span className="text-slate-400">CPU Usage</span>
                <span className="font-semibold text-white">{stats ? `${stats.cpu.toFixed(1)}%` : '--'}</span>
              </div>
              <div className="mt-2 h-40">
                <ResponsiveContainer width="100%" height="100%">
                  <AreaChart data={history}>
                    <YAxis hide domain={[0, 100]} />
                    <Tooltip
                      {...chartTooltipProps}
                      labelFormatter={() => ''}
                      formatter={(v) => [`${Number(v).toFixed(1)}%`, 'CPU']}
                    />
                    <Area type="monotone" dataKey="cpu" stroke="var(--color-accent)" fill="var(--color-accent)" fillOpacity={0.13} strokeWidth={2} isAnimationActive={false} />
                  </AreaChart>
                </ResponsiveContainer>
              </div>
            </div>
            <div className="rounded-xl border border-edge bg-panel p-4">
              <div className="flex items-center justify-between text-sm">
                <span className="text-slate-400">Memory Usage</span>
                <span className="font-semibold text-white">{stats ? formatBytes(stats.mem) : '--'}</span>
              </div>
              <div className="mt-2 h-40">
                <ResponsiveContainer width="100%" height="100%">
                  <AreaChart data={history}>
                    <YAxis hide />
                    <Tooltip
                      {...chartTooltipProps}
                      labelFormatter={() => ''}
                      formatter={(v) => [formatBytes(Number(v)), 'Memory']}
                    />
                    <Area type="monotone" dataKey="mem" stroke="var(--color-emerald-400)" fill="var(--color-emerald-400)" fillOpacity={0.13} strokeWidth={2} isAnimationActive={false} />
                  </AreaChart>
                </ResponsiveContainer>
              </div>
            </div>
          </div>

          {busy && projectProcs.length > 0 && (
            <div className="rounded-xl border border-edge bg-panel p-4">
              <div className="mb-2 flex items-center justify-between text-xs text-slate-400">
                <span className="flex items-center gap-1.5 font-medium text-slate-300">
                  <Activity size={13} className="text-accent" />
                  Process Tree ({projectProcs.length})
                </span>
                <span className="text-slate-500">Live · refreshes every 3s</span>
              </div>
              <div className="divide-y divide-edge/60 text-xs">
                {projectProcs.map((p) => (
                  <div key={p.pid} className="grid grid-cols-[5.5rem_9rem_4.5rem_5.5rem_1fr] items-center gap-3 py-1.5">
                    <span className="font-mono text-slate-400">PID {p.pid}</span>
                    <span className="truncate font-medium text-slate-200">{p.name}</span>
                    <span className="text-right font-mono text-slate-300">{p.cpu.toFixed(1)}%</span>
                    <span className="text-right font-mono text-slate-300">{formatBytes(p.mem)}</span>
                    <span className="truncate font-mono text-[11px] text-slate-500" title={p.commandLine}>
                      {p.commandLine || '—'}
                    </span>
                  </div>
                ))}
              </div>
            </div>
          )}

          {!busy && (
            <p className="text-center text-sm text-slate-500">
              Start the project to see live CPU, memory, and process tree metrics.
            </p>
          )}
        </div>
      )}

      {tab === 'settings' && <ProjectSettings project={project} />}
    </div>
  )
}
