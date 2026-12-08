import { useCallback, useEffect, useMemo, useState } from 'react'
import {
  HeartPulse,
  Loader2,
  AlertTriangle,
  CheckCircle2,
  Lock,
  Copy,
  ArrowUpCircle,
  ShieldCheck,
  Download,
  RefreshCw,
  Search,
  Check,
  X,
} from 'lucide-react'
import { api, isElectron } from '../lib/ipc'
import { useEntitlements } from '../lib/entitlements'
import { notify } from '../state/notifications'
import { UpgradePrompt } from './UpgradePrompt'
import { Skeleton, SkeletonText } from './Skeleton'
import { LogViewer } from './LogViewer'
import type { HealthReport, HealthPhase, HealthActionState, LogLine, OutdatedDep } from '../shared/types'

function updateCommand(pm: HealthReport['packageManager']): string {
  if (pm === 'yarn') return 'yarn upgrade'
  return `${pm} update`
}

function auditFixCommand(pm: HealthReport['packageManager']): string | null {
  if (pm === 'npm') return 'npm audit fix'
  if (pm === 'pnpm') return 'pnpm audit --fix'
  return null
}

function extractMajorHint(req: string): string {
  const m = req.match(/(\d{1,3})/)
  return m ? m[1] : req.trim()
}

const PHASE_LABEL: Record<HealthPhase, string> = {
  queued: 'Queued...',
  outdated: 'Checking outdated packages...',
  audit: 'Running security audit...',
  engines: 'Checking Node version...',
  done: '',
  error: '',
}

const BUMP_BADGE: Record<string, string> = {
  major: 'border-rose-500/40 bg-rose-500/10 text-rose-300',
  minor: 'border-amber-500/40 bg-amber-500/10 text-amber-300',
  patch: 'border-emerald-500/40 bg-emerald-500/10 text-emerald-300',
}

function CopyHint({ cmd }: { cmd: string }) {
  const [copied, setCopied] = useState(false)
  return (
    <button
      onClick={() => {
        navigator.clipboard.writeText(cmd)
        setCopied(true)
        setTimeout(() => setCopied(false), 1500)
      }}
      className="flex items-center gap-1.5 rounded-lg border border-edge px-2.5 py-1 font-mono text-xs text-slate-400 hover:border-accent/50"
    >
      {copied ? <Check size={11} className="text-emerald-400" /> : <Copy size={11} />}
      {copied ? 'Copied!' : cmd}
    </button>
  )
}

function ScoreBadge({ score }: { score: number }) {
  const cls =
    score >= 85
      ? 'border-emerald-500/40 bg-emerald-500/10 text-emerald-400'
      : score >= 60
        ? 'border-amber-500/40 bg-amber-500/10 text-amber-300'
        : 'border-rose-500/40 bg-rose-500/10 text-rose-300'
  const label = score >= 85 ? 'Healthy' : score >= 60 ? 'Needs attention' : 'Action needed'
  return (
    <span className={`inline-flex items-center gap-1.5 rounded-full border px-2.5 py-0.5 text-xs font-semibold ${cls}`}>
      {score}/100 · {label}
    </span>
  )
}

export function HealthPanel({ projectId }: { projectId: string }) {
  const [report, setReport] = useState<HealthReport | null>(null)
  const [phase, setPhase] = useState<HealthPhase | null>(null)
  const [initialLoad, setInitialLoad] = useState(true)
  const [selected, setSelected] = useState<Set<string>>(new Set())
  const [filter, setFilter] = useState('')
  const [showAll, setShowAll] = useState(false)
  const [actionState, setActionState] = useState<HealthActionState | null>(null)
  const [actionLogs, setActionLogs] = useState<LogLine[]>([])
  const [installingDeps, setInstallingDeps] = useState(false)
  const entitlements = useEntitlements()

  const load = useCallback(async () => {
    try {
      setReport(await api.healthGet(projectId))
    } catch {
      setReport(null)
    } finally {
      setInitialLoad(false)
    }
  }, [projectId])

  useEffect(() => {
    setReport(null)
    setPhase(null)
    setInitialLoad(true)
    setSelected(new Set())
    setFilter('')
    setShowAll(false)
    setActionState(null)
    setActionLogs([])
    load()
  }, [load])

  useEffect(() => {
    const un1 = api.onHealthStatus((id, p) => {
      if (id === projectId) setPhase(p === 'done' || p === 'error' ? null : p)
    })
    const un2 = api.onHealthResult((id, r) => {
      if (id === projectId) {
        setReport(r)
        setPhase(null)
        setSelected(new Set())
      }
    })
    const un3 = api.onHealthActionLog((id, line) => {
      if (id === projectId) {
        setActionLogs((prev) => [...prev.slice(-400), line])
      }
    })
    const un4 = api.onHealthActionState((id, st) => {
      if (id === projectId) {
        setActionState(st)
      }
    })
    return () => {
      un1()
      un2()
      un3()
      un4()
    }
  }, [projectId])

  const scanning = phase !== null
  const acting = !!actionState?.running || installingDeps
  const stale = report && Date.now() - report.scannedAt > 24 * 3600_000

  const filteredOutdated = useMemo(() => {
    if (!report) return []
    const q = filter.trim().toLowerCase()
    if (!q) return report.outdated
    return report.outdated.filter(
      (d) =>
        d.name.toLowerCase().includes(q) ||
        (d.updateType ?? '').toLowerCase().includes(q) ||
        (d.depType ?? '').toLowerCase().includes(q),
    )
  }, [report, filter])

  const visibleOutdated = showAll ? filteredOutdated : filteredOutdated.slice(0, 30)

  const toggleSelect = (name: string) => {
    setSelected((prev) => {
      const next = new Set(prev)
      if (next.has(name)) next.delete(name)
      else next.add(name)
      return next
    })
  }

  const toggleSelectAll = () => {
    if (!filteredOutdated.length) return
    if (selected.size === filteredOutdated.length) {
      setSelected(new Set())
    } else {
      setSelected(new Set(filteredOutdated.map((d) => d.name)))
    }
  }

  async function runUpdate(mode: 'wanted' | 'latest' | 'selected-wanted' | 'selected-latest', list?: OutdatedDep[]) {
    setActionLogs([])
    const packages = (list ?? []).map((d) => ({
      name: d.name,
      target: mode.endsWith('latest') ? d.latest : d.wanted,
      dev: d.depType === 'devDependencies',
    }))
    const res = await api.healthUpdatePackages(projectId, { mode, packages })
    if (res.ok) {
      notify('success', 'Dependencies updated', res.command)
    } else if (res.error) {
      notify('error', 'Update failed', res.error)
    }
  }

  async function runAuditFix(force = false) {
    setActionLogs([])
    const res = await api.healthAuditFix(projectId, { force })
    if (res.ok) {
      notify('success', 'Security audit fix complete', res.command)
    } else if (res.error) {
      notify('error', 'Audit fix failed', res.error)
    }
  }

  async function runInstallNode(version: string) {
    setActionLogs([])
    const res = await api.healthInstallNode(projectId, version)
    if (res.ok) {
      notify('success', `Installed Node ${version}`, res.command)
    } else if (res.error) {
      notify('error', 'Node install failed', res.error)
    }
  }

  async function runInstallDeps() {
    setInstallingDeps(true)
    try {
      const res = await api.installDeps(projectId)
      if (res.ok) {
        notify('success', 'Dependencies installed', 'Re-scanning project health...')
        setPhase('queued')
        await api.healthScan(projectId)
      } else if (res.error) {
        notify('error', 'Install failed', res.error)
      }
    } finally {
      setInstallingDeps(false)
    }
  }

  const selectedDeps = useMemo(
    () => (report?.outdated ?? []).filter((d) => selected.has(d.name)),
    [report, selected],
  )

  return (
    <div className="flex max-w-4xl flex-col gap-4">
      {/* ---- header bar ---- */}
      <div className="flex flex-wrap items-center gap-3">
        <button
          onClick={async () => {
            setPhase('queued')
            try {
              await api.healthScan(projectId)
            } catch {
              setPhase(null)
            }
          }}
          disabled={scanning || acting || !isElectron}
          className="flex items-center gap-2 rounded-lg bg-accent px-4 py-2 text-sm font-semibold text-accent-fg hover:bg-cyan-300 disabled:opacity-40"
        >
          {scanning ? <Loader2 size={14} className="animate-spin" /> : <HeartPulse size={14} />}
          {scanning ? PHASE_LABEL[phase] : report ? 'Re-scan health' : 'Scan project health'}
        </button>
        {report?.checks && <ScoreBadge score={report.checks.score} />}
        {report && (
          <span className={`text-xs ${stale ? 'text-amber-300' : 'text-slate-500'}`}>
            Last scan: {new Date(report.scannedAt).toLocaleString()}
            {stale && ' (stale)'}
          </span>
        )}
      </div>

      {initialLoad ? (
        <div className="rounded-xl border border-edge bg-panel p-5">
          <Skeleton className="h-4 w-36" />
          <SkeletonText lines={4} className="mt-4" />
        </div>
      ) : !report && !scanning ? (
        <p className="rounded-xl border border-dashed border-edge p-6 text-sm text-slate-500">
          No scan yet. Run a scan to check outdated packages, known vulnerabilities, Node compatibility and project readiness.
        </p>
      ) : null}

      {report?.error && (
        <p className="flex items-center gap-2 rounded-lg border border-rose-500/40 bg-rose-500/10 px-3 py-2 text-sm text-rose-300">
          <AlertTriangle size={14} /> {report.error}
        </p>
      )}

      {/* ---- live action output ---- */}
      {(actionLogs.length > 0 || actionState) && (
        <div className="rounded-xl border border-edge bg-panel p-4">
          <div className="mb-2 flex items-center justify-between gap-2">
            <div className="flex items-center gap-2 text-xs font-semibold tracking-wider text-slate-400 uppercase">
              {actionState?.running ? (
                <>
                  <Loader2 size={13} className="animate-spin text-accent" />
                  Running {actionState.action}...
                </>
              ) : actionState?.ok ? (
                <>
                  <CheckCircle2 size={13} className="text-emerald-400" />
                  {actionState.action} completed
                </>
              ) : actionState?.ok === false ? (
                <>
                  <AlertTriangle size={13} className="text-rose-400" />
                  {actionState.action} failed{actionState.error ? `: ${actionState.error}` : ''}
                </>
              ) : (
                'Action output'
              )}
            </div>
            {!actionState?.running && (
              <button
                type="button"
                onClick={() => {
                  setActionLogs([])
                  setActionState(null)
                }}
                className="rounded p-1 text-slate-500 hover:text-slate-300"
                title="Dismiss output"
              >
                <X size={13} />
              </button>
            )}
          </div>
          <LogViewer lines={actionLogs} height="h-44" onClear={() => setActionLogs([])} />
        </div>
      )}

      {report && (
        <>
          {/* ---- structural checks ---- */}
          {report.checks && (
            <div className="rounded-xl border border-edge bg-panel p-4">
              <div className="mb-2.5 flex items-center justify-between">
                <h4 className="text-xs font-semibold tracking-wider text-slate-500 uppercase">Project readiness</h4>
                <span className="font-mono text-xs text-slate-500">
                  {report.packageManager} · {report.checks.totalDeps} deps / {report.checks.devDeps} devDeps
                </span>
              </div>
              <div className="flex flex-wrap items-center gap-2 text-xs">
                <span
                  className={`inline-flex items-center gap-1.5 rounded-full border px-2.5 py-1 ${
                    report.checks.nodeModulesInstalled
                      ? 'border-emerald-500/30 bg-emerald-500/10 text-emerald-300'
                      : 'border-amber-500/40 bg-amber-500/10 text-amber-300'
                  }`}
                >
                  {report.checks.nodeModulesInstalled ? <CheckCircle2 size={11} /> : <AlertTriangle size={11} />}
                  {report.checks.nodeModulesInstalled ? 'node_modules ready' : 'node_modules missing'}
                </span>
                <span
                  className={`inline-flex items-center gap-1.5 rounded-full border px-2.5 py-1 ${
                    report.checks.lockfilePresent
                      ? 'border-emerald-500/30 bg-emerald-500/10 text-emerald-300'
                      : 'border-amber-500/40 bg-amber-500/10 text-amber-300'
                  }`}
                >
                  {report.checks.lockfilePresent ? <CheckCircle2 size={11} /> : <AlertTriangle size={11} />}
                  {report.checks.lockfilePresent ? 'Lockfile synced' : 'No lockfile'}
                </span>
                <span
                  className={`inline-flex items-center gap-1.5 rounded-full border px-2.5 py-1 ${
                    report.checks.pmAvailable
                      ? 'border-emerald-500/30 bg-emerald-500/10 text-emerald-300'
                      : 'border-rose-500/40 bg-rose-500/10 text-rose-300'
                  }`}
                >
                  {report.checks.pmAvailable ? <CheckCircle2 size={11} /> : <AlertTriangle size={11} />}
                  {report.checks.pmAvailable ? `${report.packageManager} installed` : `${report.packageManager} missing`}
                </span>
                {report.checks.envExampleMissingEnv && (
                  <span className="inline-flex items-center gap-1.5 rounded-full border border-amber-500/40 bg-amber-500/10 px-2.5 py-1 text-amber-300">
                    <AlertTriangle size={11} /> .env missing (.env.example found)
                  </span>
                )}
                {!report.checks.nodeModulesInstalled && (
                  <button
                    type="button"
                    disabled={acting || !isElectron}
                    onClick={() => void runInstallDeps()}
                    className="ml-auto inline-flex items-center gap-1.5 rounded-lg bg-accent px-3 py-1 text-xs font-semibold text-accent-fg hover:bg-cyan-300 disabled:opacity-40"
                  >
                    {installingDeps ? <Loader2 size={12} className="animate-spin" /> : <Download size={12} />}
                    Install dependencies
                  </button>
                )}
              </div>
            </div>
          )}

          {/* ---- outdated packages ---- */}
          <div className="rounded-xl border border-edge bg-panel p-4">
            <div className="mb-3 flex flex-wrap items-center justify-between gap-2">
              <h4 className="text-xs font-semibold tracking-wider text-slate-500 uppercase">
                Outdated packages ({report.outdated.length})
              </h4>
              <div className="flex flex-wrap items-center gap-2">
                {selectedDeps.length > 0 && (
                  <>
                    <button
                      type="button"
                      disabled={acting || !isElectron}
                      onClick={() => void runUpdate('selected-wanted', selectedDeps)}
                      className="inline-flex items-center gap-1.5 rounded-lg border border-accent/50 bg-accent/10 px-2.5 py-1 text-xs font-medium text-accent hover:bg-accent/20 disabled:opacity-40"
                    >
                      <ArrowUpCircle size={12} /> Update selected ({selectedDeps.length})
                    </button>
                    <button
                      type="button"
                      disabled={acting || !isElectron}
                      onClick={() => void runUpdate('selected-latest', selectedDeps)}
                      className="inline-flex items-center gap-1.5 rounded-lg border border-emerald-500/40 bg-emerald-500/10 px-2.5 py-1 text-xs font-medium text-emerald-300 hover:bg-emerald-500/20 disabled:opacity-40"
                    >
                      <ArrowUpCircle size={12} /> Selected → latest
                    </button>
                  </>
                )}
                {report.outdated.length > 0 && (
                  <>
                    <button
                      type="button"
                      disabled={acting || !isElectron}
                      onClick={() => void runUpdate('wanted')}
                      title={`Run "${updateCommand(report.packageManager)}" (safe updates within semver range)`}
                      className="inline-flex items-center gap-1.5 rounded-lg bg-accent px-3 py-1 text-xs font-semibold text-accent-fg hover:bg-cyan-300 disabled:opacity-40"
                    >
                      {actionState?.running && actionState.action === 'update' ? (
                        <Loader2 size={12} className="animate-spin" />
                      ) : (
                        <RefreshCw size={12} />
                      )}
                      Update all (safe)
                    </button>
                    <button
                      type="button"
                      disabled={acting || !isElectron}
                      onClick={() => void runUpdate('latest')}
                      title="Upgrade all outdated packages to their latest versions (may include major updates)"
                      className="inline-flex items-center gap-1.5 rounded-lg border border-edge px-2.5 py-1 text-xs font-medium text-slate-300 hover:border-accent/50 disabled:opacity-40"
                    >
                      <ArrowUpCircle size={12} /> Update all → latest
                    </button>
                    <CopyHint cmd={updateCommand(report.packageManager)} />
                  </>
                )}
                {report.outdatedError && report.packageManager === 'yarn' && (
                  <button
                    type="button"
                    disabled={acting || !isElectron}
                    onClick={() => void runUpdate('wanted')}
                    className="inline-flex items-center gap-1.5 rounded-lg bg-accent px-3 py-1 text-xs font-semibold text-accent-fg hover:bg-cyan-300 disabled:opacity-40"
                  >
                    <RefreshCw size={12} /> Run yarn up
                  </button>
                )}
              </div>
            </div>

            {report.outdated.length > 5 && (
              <div className="relative mb-2.5 max-w-xs">
                <Search size={12} className="pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-slate-500" />
                <input
                  value={filter}
                  onChange={(e) => setFilter(e.target.value)}
                  placeholder="Filter packages (name, major, dev)..."
                  className="w-full rounded-lg border border-edge bg-bg py-1.5 pr-3 pl-7 text-xs text-slate-200 outline-none focus:border-accent/60"
                />
              </div>
            )}

            {report.outdatedError ? (
              <p className="text-sm text-amber-300">{report.outdatedError}</p>
            ) : report.outdated.length === 0 ? (
              <p className="flex items-center gap-2 text-sm text-emerald-400">
                <CheckCircle2 size={14} /> All dependencies are up to date.
              </p>
            ) : (
              <div className="overflow-x-auto">
                <table className="w-full text-left text-xs">
                  <thead className="text-slate-500">
                    <tr>
                      <th className="w-7 py-1.5 pr-2">
                        <input
                          type="checkbox"
                          checked={filteredOutdated.length > 0 && selected.size === filteredOutdated.length}
                          onChange={toggleSelectAll}
                          className="accent-accent"
                          title="Select all visible"
                        />
                      </th>
                      <th className="py-1.5 pr-3 font-medium">Package</th>
                      <th className="py-1.5 pr-3 font-medium">Current</th>
                      <th className="py-1.5 pr-3 font-medium">Wanted</th>
                      <th className="py-1.5 pr-3 font-medium">Latest</th>
                      <th className="py-1.5 text-right font-medium">Action</th>
                    </tr>
                  </thead>
                  <tbody className="font-mono">
                    {visibleOutdated.map((d) => {
                      const canSafeUpdate = d.wanted && d.wanted !== '?' && d.wanted !== d.current
                      return (
                        <tr key={d.name} className="border-t border-edge/50">
                          <td className="py-1.5 pr-2">
                            <input
                              type="checkbox"
                              checked={selected.has(d.name)}
                              onChange={() => toggleSelect(d.name)}
                              className="accent-accent"
                            />
                          </td>
                          <td className="py-1.5 pr-3 text-slate-200">
                            <span className="flex flex-wrap items-center gap-1.5">
                              <span>{d.name}</span>
                              {d.depType === 'devDependencies' && (
                                <span className="rounded border border-edge px-1 py-0 text-[10px] font-sans text-slate-500">dev</span>
                              )}
                              {d.updateType && (
                                <span
                                  className={`rounded border px-1 py-0 text-[10px] font-sans ${BUMP_BADGE[d.updateType] ?? 'border-edge text-slate-400'}`}
                                >
                                  {d.updateType}
                                </span>
                              )}
                            </span>
                          </td>
                          <td className="py-1.5 pr-3 text-slate-400">{d.current ?? '—'}</td>
                          <td className="py-1.5 pr-3 text-amber-300">{d.wanted}</td>
                          <td className="py-1.5 pr-3 text-emerald-400">{d.latest}</td>
                          <td className="py-1.5 text-right font-sans">
                            <div className="inline-flex items-center gap-1">
                              {canSafeUpdate && (
                                <button
                                  type="button"
                                  disabled={acting || !isElectron}
                                  onClick={() => void runUpdate('selected-wanted', [d])}
                                  title={`Update ${d.name} to wanted (${d.wanted})`}
                                  className="rounded border border-edge px-2 py-0.5 text-[11px] text-slate-300 hover:border-accent/50 hover:text-accent disabled:opacity-40"
                                >
                                  Wanted
                                </button>
                              )}
                              <button
                                type="button"
                                disabled={acting || !isElectron}
                                onClick={() => void runUpdate('selected-latest', [d])}
                                title={`Upgrade ${d.name} to latest (${d.latest})`}
                                className="rounded border border-edge px-2 py-0.5 text-[11px] text-emerald-300 hover:border-emerald-500/50 disabled:opacity-40"
                              >
                                Latest
                              </button>
                            </div>
                          </td>
                        </tr>
                      )
                    })}
                  </tbody>
                </table>
              </div>
            )}
            {filteredOutdated.length > 30 && (
              <button
                type="button"
                onClick={() => setShowAll((v) => !v)}
                className="mt-2 text-xs text-accent hover:underline"
              >
                {showAll ? 'Show fewer' : `Show all ${filteredOutdated.length} packages`}
              </button>
            )}
          </div>

          {/* ---- security audit ---- */}
          <div className="rounded-xl border border-edge bg-panel p-4">
            <div className="mb-2 flex flex-wrap items-center justify-between gap-2">
              <h4 className="flex items-center gap-2 text-xs font-semibold tracking-wider text-slate-500 uppercase">
                Security audit
                {!entitlements.healthAudit && (
                  <span className="inline-flex items-center gap-1 rounded-full border border-amber-400/40 bg-amber-400/10 px-2 py-0.5 text-[10px] font-semibold text-amber-300 normal-case">
                    <Lock size={9} /> PRO
                  </span>
                )}
              </h4>
              {report.audit && report.audit.total > 0 && auditFixCommand(report.packageManager) && (
                <div className="flex items-center gap-2">
                  <button
                    type="button"
                    disabled={acting || !isElectron}
                    onClick={() => void runAuditFix(false)}
                    className="inline-flex items-center gap-1.5 rounded-lg border border-accent/50 bg-accent/10 px-2.5 py-1 text-xs font-medium text-accent hover:bg-accent/20 disabled:opacity-40"
                  >
                    {actionState?.running && actionState.action === 'audit-fix' ? (
                      <Loader2 size={12} className="animate-spin" />
                    ) : (
                      <ShieldCheck size={12} />
                    )}
                    Fix vulnerabilities
                  </button>
                  <CopyHint cmd={auditFixCommand(report.packageManager)!} />
                </div>
              )}
            </div>
            {!entitlements.healthAudit ? (
              <UpgradePrompt message="Dependency vulnerability scanning is part of the Pro plan." />
            ) : report.auditError && report.auditError !== 'pro_required' ? (
              <p className="text-sm text-amber-300">{report.auditError}</p>
            ) : report.audit ? (
              report.audit.total === 0 ? (
                <p className="flex items-center gap-2 text-sm text-emerald-400">
                  <CheckCircle2 size={14} /> No known vulnerabilities.
                </p>
              ) : (
                <div className="flex flex-wrap gap-2 text-xs">
                  {(
                    [
                      ['critical', report.audit.critical, 'border-rose-500/50 bg-rose-500/10 text-rose-300'],
                      ['high', report.audit.high, 'border-rose-400/40 bg-rose-400/10 text-rose-300'],
                      ['moderate', report.audit.moderate, 'border-amber-500/40 bg-amber-500/10 text-amber-300'],
                      ['low', report.audit.low, 'border-slate-600 bg-slate-700/20 text-slate-300'],
                      ['info', report.audit.info, 'border-slate-700 bg-slate-800/40 text-slate-400'],
                    ] as const
                  )
                    .filter(([, n]) => n > 0)
                    .map(([label, n, cls]) => (
                      <span key={label} className={`rounded-full border px-3 py-1 font-semibold capitalize ${cls}`}>
                        {n} {label}
                      </span>
                    ))}
                </div>
              )
            ) : (
              <p className="text-sm text-slate-500">Not scanned.</p>
            )}
          </div>

          {/* ---- node version ---- */}
          <div className="rounded-xl border border-edge bg-panel p-4">
            <div className="mb-2 flex flex-wrap items-center justify-between gap-2">
              <h4 className="text-xs font-semibold tracking-wider text-slate-500 uppercase">Node.js runtime</h4>
              {report.engines.required &&
                report.engines.satisfied === false &&
                report.engines.managerAvailable && (
                  <button
                    type="button"
                    disabled={acting || !isElectron}
                    onClick={() => void runInstallNode(extractMajorHint(report.engines.required!))}
                    className="inline-flex items-center gap-1.5 rounded-lg border border-accent/50 bg-accent/10 px-2.5 py-1 text-xs font-medium text-accent hover:bg-accent/20 disabled:opacity-40"
                  >
                    {actionState?.running && actionState.action === 'install-node' ? (
                      <Loader2 size={12} className="animate-spin" />
                    ) : (
                      <Download size={12} />
                    )}
                    Install Node {extractMajorHint(report.engines.required)} ({report.engines.managerAvailable})
                  </button>
                )}
            </div>
            {report.engines.required ? (
              report.engines.satisfied ? (
                <p className="flex items-center gap-2 text-sm text-emerald-400">
                  <CheckCircle2 size={14} /> Active Node v{report.engines.resolvedVersion ?? report.engines.installed} satisfies "{report.engines.required}"
                </p>
              ) : (
                <p className="flex items-center gap-2 text-sm text-rose-400">
                  <AlertTriangle size={14} /> Active Node v{report.engines.resolvedVersion ?? report.engines.installed} does not satisfy "{report.engines.required}"
                </p>
              )
            ) : (
              <p className="text-sm text-slate-400">
                No Node version pinned in project files (system: v{report.engines.installed}).
              </p>
            )}
            <div className="mt-2 flex flex-wrap items-center gap-2 text-xs text-slate-500">
              {report.engines.source && <span>Source: {report.engines.source}</span>}
              {report.engines.availableVersions && report.engines.availableVersions.length > 0 && (
                <span>
                  · Installed on machine:{' '}
                  <span className="font-mono text-slate-300">
                    {report.engines.availableVersions.map((v) => `v${v}`).join(', ')}
                  </span>
                </span>
              )}
            </div>
          </div>
        </>
      )}
    </div>
  )
}
