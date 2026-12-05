import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import {
  AlertTriangle,
  CheckCircle2,
  FileCode2,
  Lock,
  Plus,
  RefreshCw,
  RotateCcw,
  Save,
  Sparkles,
  Terminal,
  Trash2,
  Undo2,
} from 'lucide-react'
import { Link } from 'react-router-dom'
import type {
  NodeManager,
  PortCheck,
  PortOwner,
  Project,
  ProjectInspection,
  ProxySetupStatus,
  RunCommandPreview,
} from '../shared/types'
import { api, isElectron } from '../lib/ipc'
import { useApp } from '../state/store'
import { notify } from '../state/notifications'
import { PortConflict } from './PortConflict'
import { useEntitlements } from '../lib/entitlements'
import { Switch } from './Switch'
import { Btn, Chip } from './data/ui'

/** Everything the form edits, as plain strings/booleans so "unsaved changes" is a simple compare. */
interface Form {
  runCommand: string
  buildCommand: string
  port: string
  env: [string, string][]
  autoStart: boolean
  nodeVersion: string
  nodeManager: NodeManager
  localSlug: string
  composeFile: string
  composeAutoStart: boolean
  pinnedScripts: string[]
}

function formFromProject(p: Project): Form {
  return {
    runCommand: p.runCommand ?? '',
    buildCommand: p.buildCommand ?? '',
    port: p.preferredPort ? String(p.preferredPort) : '',
    env: Object.entries(p.env ?? {}),
    autoStart: !!p.autoStart,
    nodeVersion: p.nodeVersion ?? '',
    nodeManager: p.nodeManager ?? 'system',
    localSlug: p.localSlug ?? '',
    composeFile: p.composeFile ?? '',
    composeAutoStart: !!p.composeAutoStart,
    pinnedScripts: p.pinnedScripts ?? [],
  }
}

const sameForm = (a: Form, b: Form) => JSON.stringify(a) === JSON.stringify(b)

const ENV_KEY = /^[A-Za-z_][A-Za-z0-9_.-]*$/
const MAX_PINS = 3

/** The patch the backend gets: `undefined` clears a field (the bridge sends it as null). */
function patchFromForm(f: Form, autoStartAllowed: boolean): Partial<Project> {
  const env: Record<string, string> = {}
  for (const [k, v] of f.env) if (k.trim()) env[k.trim()] = v
  return {
    runCommand: f.runCommand.trim(),
    buildCommand: f.buildCommand.trim(),
    preferredPort: f.port ? Number(f.port) : undefined,
    env,
    // never ask for a gated feature: the backend would turn it off anyway
    autoStart: f.autoStart && autoStartAllowed,
    nodeVersion: f.nodeVersion.trim() || undefined,
    nodeManager: f.nodeManager,
    localSlug: f.localSlug.trim() || undefined,
    composeFile: f.composeFile.trim() || undefined,
    composeAutoStart: f.composeAutoStart,
    pinnedScripts: f.pinnedScripts.length ? f.pinnedScripts.slice(0, MAX_PINS) : undefined,
  }
}

const inputCls = 'w-full rounded-lg border border-edge bg-bg px-3 py-2 text-sm text-slate-200 outline-none focus:border-accent/60'

function SectionTitle({ children, aside }: { children: React.ReactNode; aside?: React.ReactNode }) {
  return (
    <div className="mb-3 flex items-center justify-between gap-3">
      <h3 className="text-sm font-semibold tracking-wider text-slate-400 uppercase">{children}</h3>
      {aside}
    </div>
  )
}

/** "Use 5173 · from vite.config.ts" — offers the value the project's own files give. */
function DetectedHint({ label, source, onUse, current }: { label: string; source: string; onUse: () => void; current: boolean }) {
  return (
    <p className="mt-1.5 flex flex-wrap items-center gap-1.5 text-xs text-slate-500">
      <Sparkles size={11} className="text-accent" />
      Project says <span className="font-mono text-slate-300">{label}</span>
      <span className="text-slate-600">· {source}</span>
      {current ? (
        <span className="text-emerald-400/80">· in use</span>
      ) : (
        <button onClick={onUse} className="rounded px-1.5 py-0.5 text-accent hover:bg-accent/10">
          Use this
        </button>
      )}
    </p>
  )
}

export function ProjectSettings({ project }: { project: Project }) {
  const refreshProjects = useApp((s) => s.refreshProjects)
  const settings = useApp((s) => s.settings)
  const status = useApp((s) => s.runtime[project.id]?.status)
  const entitlements = useEntitlements()

  const [form, setForm] = useState<Form>(() => formFromProject(project))
  const [baseline, setBaseline] = useState<Form>(() => formFromProject(project))
  const dirty = !sameForm(form, baseline)
  const set = useCallback((patch: Partial<Form>) => setForm((f) => ({ ...f, ...patch })), [])

  const [inspection, setInspection] = useState<ProjectInspection | null>(null)
  const [inspecting, setInspecting] = useState(false)
  const [preview, setPreview] = useState<RunCommandPreview | null>(null)
  const [portCheck, setPortCheck] = useState<PortCheck | null>(null)
  const [portOwner, setPortOwner] = useState<PortOwner | null>(null)
  const [slugError, setSlugError] = useState('')
  const [proxyStatus, setProxyStatus] = useState<ProxySetupStatus | null>(null)
  const [saving, setSaving] = useState(false)
  const [savedAt, setSavedAt] = useState<number | null>(null)
  const [saveError, setSaveError] = useState('')
  const [restarting, setRestarting] = useState(false)

  // ---- keep the form in step with the stored project -------------------------------
  // A refresh (another window, Re-read project, the backend fixing a value) changes the
  // project prop. With no unsaved edits the form follows it; with edits it keeps them and
  // only moves the baseline, so "unsaved changes" stays truthful.
  const projectKey = JSON.stringify(formFromProject(project))
  const lastId = useRef(project.id)
  const dirtyRef = useRef(dirty)
  dirtyRef.current = dirty
  useEffect(() => {
    const fresh = formFromProject(project)
    const switched = lastId.current !== project.id
    lastId.current = project.id
    setBaseline(fresh)
    if (switched || !dirtyRef.current) {
      setForm(fresh)
      setSaveError('')
      setSlugError('')
    }
    if (switched) setSavedAt(null)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [projectKey, project.id])

  // ---- what the project's files say ---------------------------------------------------
  const inspectSeq = useRef(0)
  const inspect = useCallback(
    async (runCommand: string) => {
      const seq = ++inspectSeq.current
      setInspecting(true)
      try {
        const res = await api.projectsInspect(project.id, runCommand)
        if (seq === inspectSeq.current) setInspection(res)
      } catch {
        if (seq === inspectSeq.current) setInspection(null)
      } finally {
        if (seq === inspectSeq.current) setInspecting(false)
      }
    },
    [project.id],
  )
  // the dev port depends on which script runs, so read it again as the command changes
  useEffect(() => {
    const t = setTimeout(() => void inspect(form.runCommand), inspection ? 400 : 0)
    return () => clearTimeout(t)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [form.runCommand, inspect])

  // ---- the exact command the runner will use, with the unsaved edits applied ---------
  const previewPatch = useMemo(
    () => JSON.stringify({ runCommand: form.runCommand, preferredPort: form.port ? Number(form.port) : null, nodeVersion: form.nodeVersion.trim() || null, nodeManager: form.nodeManager }),
    [form.runCommand, form.port, form.nodeVersion, form.nodeManager],
  )
  useEffect(() => {
    let cancelled = false
    const t = setTimeout(async () => {
      try {
        const res = await api.runnerPreviewCommand(project.id, JSON.parse(previewPatch))
        if (!cancelled) setPreview(res)
      } catch {
        if (!cancelled) setPreview(null)
      }
    }, 250)
    return () => {
      cancelled = true
      clearTimeout(t)
    }
  }, [previewPatch, project.id])

  // ---- port availability ------------------------------------------------------------
  useEffect(() => {
    const n = Number(form.port)
    if (!form.port || !Number.isInteger(n) || n < 1 || n > 65535) {
      setPortCheck(null)
      setPortOwner(null)
      return
    }
    let cancelled = false
    const t = setTimeout(async () => {
      const res = await api.checkPort(n, project.id)
      if (cancelled) return
      setPortCheck(res)
      // occupied by a live process → resolve who owns it (heavier, so only on demand)
      if (!res.free) {
        const owner = await api.getPortOwner(n)
        if (!cancelled) setPortOwner(owner)
      } else {
        setPortOwner(null)
      }
    }, 300)
    return () => {
      cancelled = true
      clearTimeout(t)
    }
  }, [form.port, project.id])

  useEffect(() => {
    if (isElectron) void api.proxyStatus().then(setProxyStatus).catch(() => setProxyStatus(null))
  }, [])

  // ---- derived ----------------------------------------------------------------------
  const pm = inspection?.packageManager ?? project.packageManager ?? 'npm'
  const scripts = inspection?.scripts ?? []
  const scriptCmd = (name: string) => `${pm} run ${name}`
  const devScripts = scripts.filter((s) => ['dev', 'start', 'serve', 'preview', 'develop'].includes(s.name))
  const buildScripts = scripts.filter((s) => /^build/.test(s.name))

  const portNum = Number(form.port)
  const portInvalid = !!form.port && (!Number.isInteger(portNum) || portNum < 1 || portNum > 65535)
  const portWarning = portCheck && (!portCheck.free || portCheck.reserved || portCheck.usedByProject)

  const envIssues = useMemo(() => {
    const seen = new Map<string, number>()
    const issues: Record<number, string> = {}
    form.env.forEach(([k], i) => {
      const key = k.trim()
      if (!key) return
      if (!ENV_KEY.test(key)) issues[i] = 'Letters, digits and _ only; must not start with a digit'
      else if (seen.has(key)) issues[i] = `Duplicate of row ${seen.get(key)! + 1} — the last one wins`
      else seen.set(key, i)
    })
    return issues
  }, [form.env])
  const envBlocking = Object.values(envIssues).some((m) => !m.startsWith('Duplicate'))

  function previewSlug() {
    const raw = form.localSlug.trim() || project.name
    return (
      raw
        .toLowerCase()
        .replace(/[^a-z0-9]+/g, '-')
        .replace(/^-+|-+$/g, '')
        .slice(0, 48) || 'app'
    )
  }
  const domainSuffix = settings?.localDomainSuffix ?? 'test'
  const httpsPort = proxyStatus?.httpsPort ?? 443
  const previewDomain = `${previewSlug()}.${domainSuffix}`
  const previewUrl = httpsPort === 443 ? `https://${previewDomain}/` : `https://${previewDomain}:${httpsPort}/`

  const isRunning = status === 'running' || status === 'starting'

  // ---- actions ----------------------------------------------------------------------
  async function save() {
    if (portInvalid) {
      setSaveError('The port must be a whole number from 1 to 65535.')
      return
    }
    if (envBlocking) {
      setSaveError('Fix the highlighted environment variable names first.')
      return
    }
    setSaving(true)
    setSaveError('')
    try {
      if (form.localSlug.trim()) {
        const err = await api.proxyValidateSlug(form.localSlug.trim(), project.id)
        if (err) {
          setSlugError(err)
          setSaving(false)
          return
        }
      }
      setSlugError('')
      const updated = await api.updateProject(project.id, patchFromForm(form, entitlements.autoStartProjects))
      if (!updated) {
        setSaveError('The change was not saved — the project may have been removed. Refresh and try again.')
        return
      }
      const fresh = formFromProject(updated)
      setBaseline(fresh)
      setForm(fresh)
      setSavedAt(Date.now())
      await refreshProjects()
      void inspect(fresh.runCommand)
    } catch (e) {
      setSaveError(e instanceof Error ? e.message : String(e))
    } finally {
      setSaving(false)
    }
  }

  function discard() {
    setForm(baseline)
    setSaveError('')
    setSlugError('')
  }

  async function reread() {
    setInspecting(true)
    try {
      const updated = await api.projectsRedetect(project.id)
      await refreshProjects()
      await inspect(form.runCommand)
      if (updated) {
        notify('success', 'Project re-read', `${updated.frameworks.join(', ') || updated.framework} · ${updated.packageManager ?? 'npm'} · output ${updated.outputDir}`)
      } else {
        notify('error', 'Could not re-read the project', 'The project folder was not found.')
      }
    } catch (e) {
      notify('error', 'Could not re-read the project', e instanceof Error ? e.message : String(e))
    } finally {
      setInspecting(false)
    }
  }

  async function restart() {
    setRestarting(true)
    try {
      const res = await api.restartProject(project.id)
      if (res.ok) {
        setSavedAt(null)
        notify('success', `Restarting ${project.name}`, 'The new settings are being applied.')
      } else notify('error', `Could not restart ${project.name}`, res.error)
    } finally {
      setRestarting(false)
    }
  }

  function togglePin(name: string) {
    const has = form.pinnedScripts.includes(name)
    if (has) set({ pinnedScripts: form.pinnedScripts.filter((s) => s !== name) })
    else if (form.pinnedScripts.length < MAX_PINS) set({ pinnedScripts: [...form.pinnedScripts, name] })
  }

  const detectedPort = inspection?.port
  const detectedNode = inspection?.nodeVersion

  return (
    <div className="flex max-w-3xl flex-col gap-6">
      {/* ---- action bar ---- */}
      <div className="sticky top-0 z-10 -mx-1 flex flex-wrap items-center gap-2 rounded-xl border border-edge bg-panel/95 px-3 py-2 backdrop-blur">
        {dirty ? (
          <Chip tone="amber">Unsaved changes</Chip>
        ) : savedAt ? (
          <Chip tone="emerald">
            <CheckCircle2 size={11} /> Saved
          </Chip>
        ) : (
          <span className="text-xs text-slate-500">Settings are stored by DevFlow and used when it runs this project.</span>
        )}
        {savedAt && !dirty && isRunning && (
          <span className="text-xs text-slate-400">The dev server is still running with the old settings.</span>
        )}
        <div className="ml-auto flex items-center gap-2">
          <Btn size="sm" variant="ghost" icon={<RefreshCw size={13} className={inspecting ? 'animate-spin' : ''} />} onClick={() => void reread()} disabled={inspecting} title="Read package.json, lockfiles, .nvmrc and framework config again">
            Re-read project
          </Btn>
          {dirty && (
            <Btn size="sm" variant="secondary" icon={<Undo2 size={13} />} onClick={discard} disabled={saving}>
              Discard
            </Btn>
          )}
          {savedAt && !dirty && isRunning ? (
            <Btn size="sm" variant="primary" icon={<RotateCcw size={13} />} busy={restarting} onClick={() => void restart()}>
              Restart to apply
            </Btn>
          ) : (
            <Btn size="sm" variant="primary" icon={<Save size={13} />} busy={saving} onClick={() => void save()} disabled={!dirty || saving}>
              Save changes
            </Btn>
          )}
        </div>
        {saveError && (
          <p className="flex w-full items-center gap-2 text-xs text-rose-400">
            <AlertTriangle size={13} /> {saveError}
          </p>
        )}
      </div>

      {/* ---- detected from the project ---- */}
      <section className="rounded-xl border border-edge bg-panel p-4">
        <SectionTitle
          aside={inspecting ? <span className="text-xs text-slate-500">Reading…</span> : null}
        >
          Detected from project files
        </SectionTitle>
        {!inspection ? (
          <p className="text-sm text-slate-500">{inspecting ? 'Reading the project…' : 'Could not read the project folder.'}</p>
        ) : !inspection.exists ? (
          <p className="flex items-center gap-2 text-sm text-rose-400">
            <AlertTriangle size={14} /> The project folder no longer exists: <span className="font-mono">{project.path}</span>
          </p>
        ) : (
          <div className="flex flex-col gap-3">
            {inspection.packageJsonError && (
              <p className="flex items-start gap-2 rounded-lg border border-rose-500/30 bg-rose-500/10 px-3 py-2 text-xs text-rose-300">
                <AlertTriangle size={13} className="mt-0.5 shrink-0" /> package.json could not be read: {inspection.packageJsonError}
              </p>
            )}
            {!inspection.hasPackageJson && !inspection.packageJsonError && (
              <p className="text-xs text-amber-300">No package.json in this folder — scripts and Node settings can't be detected.</p>
            )}
            <dl className="grid grid-cols-1 gap-x-6 gap-y-2 text-sm sm:grid-cols-2">
              <div className="flex justify-between gap-3">
                <dt className="text-slate-500">Package manager</dt>
                <dd className="text-right text-slate-200">
                  {inspection.packageManager} <span className="text-xs text-slate-500">· {inspection.packageManagerSource}</span>
                </dd>
              </div>
              <div className="flex justify-between gap-3">
                <dt className="text-slate-500">Framework</dt>
                <dd className="text-right text-slate-200">{inspection.frameworks.join(', ') || inspection.framework}</dd>
              </div>
              <div className="flex justify-between gap-3">
                <dt className="text-slate-500">Dev server port</dt>
                <dd className="text-right text-slate-200">
                  {detectedPort ? (
                    <>
                      {detectedPort.value} <span className="text-xs text-slate-500">· {detectedPort.source}</span>
                    </>
                  ) : (
                    <>
                      {inspection.defaultPort} <span className="text-xs text-slate-500">· framework default</span>
                    </>
                  )}
                </dd>
              </div>
              <div className="flex justify-between gap-3">
                <dt className="text-slate-500">Node version</dt>
                <dd className="text-right text-slate-200">
                  {detectedNode ? (
                    <>
                      {detectedNode.value} <span className="text-xs text-slate-500">· {detectedNode.source}</span>
                    </>
                  ) : (
                    <span className="text-slate-500">not pinned</span>
                  )}
                </dd>
              </div>
              <div className="flex justify-between gap-3">
                <dt className="text-slate-500">Build output</dt>
                <dd className="text-right font-mono text-xs text-slate-200">{inspection.outputDir}</dd>
              </div>
              <div className="flex justify-between gap-3">
                <dt className="text-slate-500">Dependencies</dt>
                <dd className={`text-right ${inspection.nodeModules ? 'text-emerald-400' : 'text-amber-300'}`}>
                  {inspection.nodeModules ? 'installed' : 'node_modules missing'}
                </dd>
              </div>
            </dl>
            {(inspection.envFiles.length > 0 || inspection.composeFiles.length > 0 || inspection.lockfiles.length > 0) && (
              <div className="flex flex-wrap gap-1.5">
                {inspection.lockfiles.map((f) => (
                  <Chip key={f}>
                    <FileCode2 size={10} /> {f}
                  </Chip>
                ))}
                {inspection.envFiles.map((f) => (
                  <Chip key={f} tone="sky">
                    {f}
                  </Chip>
                ))}
                {inspection.composeFiles.map((f) => (
                  <Chip key={f} tone="violet">
                    {f}
                  </Chip>
                ))}
              </div>
            )}
          </div>
        )}
      </section>

      {/* ---- run & build ---- */}
      <section>
        <SectionTitle>Project Execution</SectionTitle>
        <label className="mb-1 block text-xs text-slate-500">Run command</label>
        <input
          value={form.runCommand}
          onChange={(e) => set({ runCommand: e.target.value })}
          placeholder={inspection?.detectedRunCommand || 'npm run dev'}
          list={`run-scripts-${project.id}`}
          className={inputCls}
        />
        <datalist id={`run-scripts-${project.id}`}>
          {scripts.map((s) => (
            <option key={s.name} value={scriptCmd(s.name)} label={s.command} />
          ))}
        </datalist>
        <div className="mt-1.5 flex flex-wrap items-center gap-1.5 text-xs text-slate-500">
          {!form.runCommand.trim() && inspection && (
            <span>
              Empty → DevFlow runs <span className="font-mono text-slate-300">{inspection.detectedRunCommand}</span>.
            </span>
          )}
          {devScripts.map((s) => (
            <button
              key={s.name}
              onClick={() => set({ runCommand: scriptCmd(s.name) })}
              title={s.command}
              className={`rounded-md border px-2 py-0.5 font-mono ${
                form.runCommand.trim() === scriptCmd(s.name) ? 'border-accent/50 bg-accent/10 text-accent' : 'border-edge text-slate-400 hover:border-accent/40'
              }`}
            >
              {s.name}
            </button>
          ))}
        </div>

        <label className="mt-4 mb-1 block text-xs text-slate-500">Build command</label>
        <input
          value={form.buildCommand}
          onChange={(e) => set({ buildCommand: e.target.value })}
          placeholder={inspection?.detectedBuildCommand || 'npm run build'}
          list={`build-scripts-${project.id}`}
          className={inputCls}
        />
        <datalist id={`build-scripts-${project.id}`}>
          {scripts.map((s) => (
            <option key={s.name} value={scriptCmd(s.name)} label={s.command} />
          ))}
        </datalist>
        <div className="mt-1.5 flex flex-wrap items-center gap-1.5 text-xs text-slate-500">
          {!form.buildCommand.trim() && inspection && (
            <span>
              Empty → <span className="font-mono text-slate-300">{inspection.detectedBuildCommand}</span>.
            </span>
          )}
          {buildScripts.map((s) => (
            <button
              key={s.name}
              onClick={() => set({ buildCommand: scriptCmd(s.name) })}
              title={s.command}
              className={`rounded-md border px-2 py-0.5 font-mono ${
                form.buildCommand.trim() === scriptCmd(s.name) ? 'border-accent/50 bg-accent/10 text-accent' : 'border-edge text-slate-400 hover:border-accent/40'
              }`}
            >
              {s.name}
            </button>
          ))}
        </div>

        <div className="mt-4 rounded-lg border border-edge bg-bg px-3 py-2.5">
          <p className="mb-1 flex items-center gap-1.5 text-[11px] font-semibold tracking-wider text-slate-500 uppercase">
            <Terminal size={11} /> DevFlow will start it as
          </p>
          {preview ? (
            <>
              <p className="font-mono text-xs break-all text-slate-200 select-text">
                <span className="text-slate-500">&gt; </span>
                {preview.env.map(([k, v]) => (
                  <span key={k} className="text-sky-300">
                    {k}={v}{' '}
                  </span>
                ))}
                {preview.command}
              </p>
              {preview.warning && (
                <p className="mt-1 flex items-center gap-1.5 text-xs text-amber-300">
                  <AlertTriangle size={12} /> {preview.warning}
                </p>
              )}
            </>
          ) : (
            <p className="text-xs text-slate-500">…</p>
          )}
        </div>

        <div className={`mt-4 flex items-center gap-2.5 text-sm text-slate-300 ${entitlements.autoStartProjects ? '' : 'opacity-60'}`}>
          <Switch
            checked={form.autoStart && entitlements.autoStartProjects}
            disabled={!entitlements.autoStartProjects}
            onChange={(v) => set({ autoStart: v })}
            size="sm"
          />
          Auto-start dev server when DevFlow launches
          {!entitlements.autoStartProjects && (
            <Link
              to="/account"
              className="inline-flex items-center gap-1 rounded-full border border-amber-400/40 bg-amber-400/10 px-2 py-0.5 text-[10px] font-semibold text-amber-300"
            >
              <Lock size={9} /> PRO
            </Link>
          )}
        </div>
      </section>

      {/* ---- port ---- */}
      <section>
        <SectionTitle>Server &amp; Ports</SectionTitle>
        <div className="flex items-start gap-4">
          <div className="w-48">
            <label className="mb-1 block text-xs text-slate-500">Preferred port</label>
            <input
              value={form.port}
              onChange={(e) => set({ port: e.target.value.replace(/\D/g, '').slice(0, 5) })}
              placeholder={String(detectedPort?.value ?? project.defaultPort)}
              className={`w-full rounded-lg border bg-bg px-3 py-2 text-sm text-slate-200 outline-none ${
                portWarning || portInvalid ? 'border-rose-500/60' : 'border-edge focus:border-accent/60'
              }`}
            />
          </div>
          <div className="flex-1 pt-6">
            {portInvalid ? (
              <p className="flex items-center gap-2 text-sm text-rose-400">
                <AlertTriangle size={15} /> Use a port from 1 to 65535.
              </p>
            ) : portCheck ? (
              portWarning ? (
                <p className="flex items-center gap-2 text-sm text-rose-400">
                  <AlertTriangle size={15} />
                  {!portCheck.free
                    ? `Port ${portCheck.port} is currently in use.`
                    : portCheck.reserved
                      ? `Port ${portCheck.port} is reserved by your port rules.`
                      : `Port ${portCheck.port} is assigned to project "${portCheck.usedByProject}".`}
                </p>
              ) : (
                <p className="flex items-center gap-2 text-sm text-emerald-400">
                  <CheckCircle2 size={15} /> Available · http://localhost:{form.port}/
                </p>
              )
            ) : (
              !form.port && (
                <p className="text-xs text-slate-500">
                  Empty → the project's own port ({detectedPort ? `${detectedPort.value}, ${detectedPort.source}` : `${project.defaultPort}, framework default`}).
                </p>
              )
            )}
          </div>
        </div>
        {detectedPort && (
          <DetectedHint
            label={String(detectedPort.value)}
            source={detectedPort.source}
            current={form.port === String(detectedPort.value)}
            onUse={() => set({ port: String(detectedPort.value) })}
          />
        )}
        {portCheck && !portCheck.free && portOwner && (
          <div className="mt-3">
            <PortConflict
              owner={portOwner}
              onResolved={async () => {
                setPortOwner(null)
                setPortCheck(await api.checkPort(Number(form.port), project.id))
              }}
              onDismiss={() => setPortOwner(null)}
            />
          </div>
        )}
      </section>

      {/* ---- node ---- */}
      <section>
        <SectionTitle>Node.js</SectionTitle>
        <div className="grid gap-3 sm:grid-cols-2">
          <div>
            <label className="mb-1 block text-xs text-slate-500">Node version</label>
            <input
              value={form.nodeVersion}
              onChange={(e) => set({ nodeVersion: e.target.value })}
              placeholder={detectedNode?.value ?? 'system default'}
              className={inputCls}
            />
          </div>
          <div>
            <label className="mb-1 block text-xs text-slate-500">Version manager</label>
            <select value={form.nodeManager} onChange={(e) => set({ nodeManager: e.target.value as NodeManager })} className={inputCls}>
              <option value="system">Automatic</option>
              <option value="fnm">fnm</option>
              <option value="nvm">nvm</option>
              <option value="volta">volta</option>
            </select>
          </div>
        </div>
        {detectedNode && (
          <DetectedHint
            label={detectedNode.value}
            source={detectedNode.source}
            current={form.nodeVersion.trim() === detectedNode.value}
            onUse={() => set({ nodeVersion: detectedNode.value })}
          />
        )}
        {form.nodeManager === 'system' && (
          <p className="mt-1.5 text-xs text-slate-500">
            Automatic: switches with your preferred manager from Settings, else any installed fnm, nvm or volta. With none installed, the system Node is used and only checked
            against this version.
          </p>
        )}
        {form.nodeManager !== 'system' && (
          <p className="mt-1.5 text-xs text-slate-500">Used only if {form.nodeManager} is installed; otherwise DevFlow falls back to Automatic.</p>
        )}
      </section>

      {/* ---- local https ---- */}
      <section>
        <SectionTitle>Local HTTPS</SectionTitle>
        {!settings?.localDomainsEnabled ? (
          <p className="mb-3 text-sm text-amber-300/90">
            Local HTTPS is off.{' '}
            <Link to="/settings" className="text-accent underline-offset-2 hover:underline">
              Enable it in Settings
            </Link>{' '}
            and run setup, then restart the dev server.
          </p>
        ) : !proxyStatus?.ready ? (
          <p className="mb-3 text-sm text-amber-300/90">
            Setup is incomplete (mkcert, Caddy, or hosts file).{' '}
            <Link to="/settings" className="text-accent underline-offset-2 hover:underline">
              Run Local HTTPS setup
            </Link>{' '}
            as Administrator once.
          </p>
        ) : null}
        <label className="mb-1 block text-xs text-slate-500">Domain slug</label>
        <input
          value={form.localSlug}
          onChange={(e) => {
            set({ localSlug: e.target.value })
            setSlugError('')
          }}
          placeholder={previewSlug()}
          className={`${inputCls} max-w-xs`}
        />
        <p className="mt-2 text-xs text-slate-500">
          URL after save + dev server restart: <span className="font-mono text-slate-300">{previewUrl}</span>
        </p>
        {slugError && <p className="mt-1 text-xs text-rose-400">{slugError}</p>}
      </section>

      {/* ---- compose ---- */}
      <section>
        <SectionTitle>Docker Compose</SectionTitle>
        <label className="mb-1 block text-xs text-slate-500">Compose file (relative path)</label>
        <input
          value={form.composeFile}
          onChange={(e) => set({ composeFile: e.target.value })}
          placeholder={inspection?.composeFiles[0] ?? 'docker-compose.yml'}
          list={`compose-files-${project.id}`}
          className={`${inputCls} mb-1.5`}
        />
        <datalist id={`compose-files-${project.id}`}>
          {inspection?.composeFiles.map((f) => <option key={f} value={f} />)}
        </datalist>
        {inspection && (
          <p className="mb-3 text-xs text-slate-500">
            {inspection.composeFiles.length
              ? <>Found in the project: {inspection.composeFiles.map((f, i) => (
                  <button key={f} onClick={() => set({ composeFile: f })} className="font-mono text-accent hover:underline">
                    {i > 0 ? ', ' : ''}
                    {f}
                  </button>
                ))}</>
              : 'No compose file found in the project folder.'}
            {form.composeFile.trim() && inspection.composeFiles.length > 0 && !inspection.composeFiles.includes(form.composeFile.trim().replace(/\\/g, '/')) && (
              <span className="ml-1 text-amber-300">· “{form.composeFile.trim()}” is not one of them.</span>
            )}
          </p>
        )}
        <div className="flex items-center gap-2.5 text-sm text-slate-300">
          <Switch checked={form.composeAutoStart} onChange={(v) => set({ composeAutoStart: v })} size="sm" />
          Start stack before dev server
        </div>
      </section>

      {/* ---- pinned scripts ---- */}
      <section>
        <SectionTitle aside={<span className="text-xs text-slate-500">{form.pinnedScripts.length}/{MAX_PINS}</span>}>Pinned scripts</SectionTitle>
        {scripts.length ? (
          <div className="flex flex-wrap gap-1.5">
            {scripts.map((s) => {
              const on = form.pinnedScripts.includes(s.name)
              const full = !on && form.pinnedScripts.length >= MAX_PINS
              return (
                <button
                  key={s.name}
                  onClick={() => togglePin(s.name)}
                  disabled={full}
                  title={full ? `Up to ${MAX_PINS} scripts can be pinned` : s.command}
                  className={`rounded-md border px-2.5 py-1 font-mono text-xs transition-colors disabled:opacity-40 ${
                    on ? 'border-accent/50 bg-accent/10 text-accent' : 'border-edge text-slate-400 hover:border-accent/40'
                  }`}
                >
                  {s.name}
                </button>
              )
            })}
            {form.pinnedScripts
              .filter((n) => !scripts.some((s) => s.name === n))
              .map((n) => (
                <button key={n} onClick={() => togglePin(n)} title="No longer in package.json — click to unpin" className="rounded-md border border-rose-500/40 px-2.5 py-1 font-mono text-xs text-rose-300 line-through">
                  {n}
                </button>
              ))}
          </div>
        ) : (
          <input
            value={form.pinnedScripts.join(', ')}
            onChange={(e) =>
              set({
                pinnedScripts: e.target.value
                  .split(',')
                  .map((x) => x.trim())
                  .filter(Boolean)
                  .slice(0, MAX_PINS),
              })
            }
            placeholder="lint, test, format"
            className={inputCls}
          />
        )}
        <p className="mt-1.5 text-xs text-slate-500">Shown first in the Scripts tab.</p>
      </section>

      {/* ---- devflow env overrides ---- */}
      <section>
        <SectionTitle>Environment overrides</SectionTitle>
        <p className="mb-3 text-xs text-slate-500">
          Added on top of the project's .env files when DevFlow starts the dev server. Stored in DevFlow only — no project file is changed. To edit the
          project's files, use the <span className="text-slate-300">.env</span> tab.
        </p>
        <div className="flex flex-col gap-2">
          {form.env.map(([k, v], i) => (
            <div key={i}>
              <div className="flex gap-2">
                <input
                  value={k}
                  onChange={(e) => set({ env: form.env.map((kv, j) => (j === i ? [e.target.value, kv[1]] : kv)) })}
                  placeholder="KEY"
                  className={`w-56 rounded-lg border bg-bg px-3 py-2 font-mono text-sm text-slate-200 outline-none ${
                    envIssues[i] ? (envIssues[i].startsWith('Duplicate') ? 'border-amber-500/60' : 'border-rose-500/60') : 'border-edge focus:border-accent/60'
                  }`}
                />
                <input
                  value={v}
                  onChange={(e) => set({ env: form.env.map((kv, j) => (j === i ? [kv[0], e.target.value] : kv)) })}
                  placeholder="value"
                  className="flex-1 rounded-lg border border-edge bg-bg px-3 py-2 font-mono text-sm text-slate-200 outline-none focus:border-accent/60"
                />
                <button onClick={() => set({ env: form.env.filter((_, j) => j !== i) })} className="rounded-lg p-2 text-slate-500 hover:text-rose-400" title="Remove">
                  <Trash2 size={15} />
                </button>
              </div>
              {envIssues[i] && (
                <p className={`mt-1 text-xs ${envIssues[i].startsWith('Duplicate') ? 'text-amber-300' : 'text-rose-400'}`}>{envIssues[i]}</p>
              )}
            </div>
          ))}
          <button
            onClick={() => set({ env: [...form.env, ['', '']] })}
            className="flex w-fit items-center gap-2 rounded-lg border border-edge px-3 py-1.5 text-sm text-slate-300 hover:border-accent/50"
          >
            <Plus size={14} /> Add override
          </button>
        </div>
      </section>
    </div>
  )
}
