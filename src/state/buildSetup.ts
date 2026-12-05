import { create } from 'zustand'
import { api } from '../lib/ipc'
import { notify } from './notifications'
import type {
  BuildConfig,
  BuildDetection,
  BuildPreflightResult,
  BuildRunState,
  LogLine,
} from '../shared/types'

export const WIZARD_STEPS = ['Project Detection', 'Build Configuration', 'Export & Review', 'Build Progress', 'Build Complete'] as const
const DEFAULT_NAMING_TEMPLATE = '{appName}-{version}-{platform}-{arch}'

function defaultConfig(detection: BuildDetection): BuildConfig {
  const recommendedExclusions = detection.exclusions.filter((e) => e.recommended).map((e) => e.path)
  // "deps-missing" in the health report already tells us node_modules is absent —
  // used to default "install before build" on for a fresh checkout
  const depsMissing = detection.health.some((h) => h.id === 'deps-missing')
  return {
    projectPath: detection.projectPath,
    framework: detection.framework,
    isElectron: detection.isElectron,
    iconPath: detection.iconPath,
    electronVersion: detection.electronVersion,
    appName: detection.appName,
    packageName: detection.packageName,
    version: detection.version,
    versionSource: 'package',
    incrementType: 'patch',
    appId: detection.isElectron ? `com.devflow.${detection.packageName.replace(/[^a-z0-9]/gi, '')}` : undefined,
    publisher: '',
    buildCommand: detection.buildCommand,
    preBuildCommand: '',
    postBuildCommand: '',
    packageManager: detection.packageManager,
    outputDir: detection.outputDir,
    cleanOutputDir: false,
    installDepsBeforeBuild: depsMissing,
    runTypeCheck: false,
    runLint: false,
    runTests: false,
    targets: detection.supportedTargets.slice(0, detection.isElectron ? 3 : 1),
    excludedPaths: recommendedExclusions,
    exportDir: defaultExportDir(detection.projectPath, detection.appName, detection.version),
    namingTemplate: DEFAULT_NAMING_TEMPLATE,
  }
}

function defaultExportDir(projectPath: string, appName: string, version: string) {
  return `${projectPath}\\release\\${appName}\\${version}`
}

/**
 * A saved config is the user's choices from the last build, but the project
 * keeps moving: the version in package.json is bumped, a framework or package
 * manager changes, a target stops being buildable. Keep what the user chose,
 * and take from the fresh detection everything they can't choose or left on
 * "follow the project".
 */
function mergeSavedConfig(saved: Partial<BuildConfig>, detection: BuildDetection): BuildConfig {
  const base = defaultConfig(detection)
  const merged: BuildConfig = { ...base, ...saved } as BuildConfig
  // never editable in the wizard: always the project's current state
  merged.projectPath = detection.projectPath
  merged.framework = detection.framework
  merged.isElectron = detection.isElectron
  merged.electronVersion = detection.electronVersion
  merged.iconPath = detection.iconPath
  merged.packageManager = detection.packageManager
  // "use the version in package.json" means the version in package.json now
  if (merged.versionSource === 'package' || !merged.version) merged.version = detection.version
  // the export folder was the default one for the old version → move it along
  const oldDefault = saved.appName && saved.version ? defaultExportDir(detection.projectPath, saved.appName, saved.version) : null
  if (!merged.exportDir || (oldDefault && merged.exportDir === oldDefault)) {
    merged.exportDir = defaultExportDir(detection.projectPath, merged.appName, merged.version)
  }
  // a target that is no longer buildable here would fail the build at preflight
  const supported = new Set(detection.supportedTargets)
  const targets = (merged.targets ?? []).filter((t) => supported.has(t))
  merged.targets = targets.length ? targets : base.targets
  merged.excludedPaths = merged.excludedPaths ?? base.excludedPaths
  return merged
}

function errorText(e: unknown): string {
  return e instanceof Error ? e.message : String(e)
}

interface BuildSetupState {
  step: number
  detecting: boolean
  detection: BuildDetection | null
  detectError: string | null
  config: BuildConfig | null
  preflight: BuildPreflightResult | null
  preflighting: boolean
  buildId: string | null
  runState: BuildRunState | null
  logs: LogLine[]
  recentPaths: string[]
  starting: boolean

  loadRecentPaths: () => Promise<void>
  pickProject: () => Promise<void>
  selectProject: (dir: string) => Promise<void>
  /** Read the project again (package.json, lockfiles, targets) keeping the choices made so far. */
  redetect: () => Promise<void>
  setConfig: (patch: Partial<BuildConfig>) => void
  toggleExclusion: (path: string) => void
  goToStep: (n: number) => void
  next: () => void
  back: () => void
  runPreflightCheck: () => Promise<void>
  startBuild: () => Promise<void>
  cancelBuild: () => void
  retryBuild: () => Promise<void>
  reset: () => void
}

let preflightSeq = 0

export const useBuildSetup = create<BuildSetupState>((set, get) => ({
  step: 0,
  detecting: false,
  detection: null,
  detectError: null,
  config: null,
  preflight: null,
  preflighting: false,
  buildId: null,
  runState: null,
  logs: [],
  recentPaths: [],
  starting: false,

  loadRecentPaths: async () => {
    try {
      set({ recentPaths: await api.buildRecentPaths() })
    } catch {
      /* the list is a convenience: an empty one is fine */
    }
  },

  pickProject: async () => {
    const dir = await api.pickFolder('Choose a project folder to build')
    if (dir) await get().selectProject(dir)
  },

  selectProject: async (dir: string) => {
    set({ detecting: true, detectError: null, detection: null, config: null, preflight: null })
    try {
      const res = await api.buildDetect(dir)
      if (!res || 'error' in res) {
        set({ detecting: false, detectError: res?.error ?? 'Could not read this project.' })
        return
      }
      const detection = res as BuildDetection
      const saved = (await api.buildGetConfig(dir).catch(() => null)) as Partial<BuildConfig> | null
      const config = saved ? mergeSavedConfig(saved, detection) : defaultConfig(detection)
      set({ detecting: false, detection, config, step: 0 })
      void get().loadRecentPaths()
    } catch (e) {
      set({ detecting: false, detectError: errorText(e) })
    }
  },

  redetect: async () => {
    const { detection } = get()
    if (!detection || get().detecting) return
    set({ detecting: true })
    try {
      const res = await api.buildDetect(detection.projectPath)
      if (!res || 'error' in res) {
        // the wizard still holds the previous detection, so say it rather than
        // replacing the wizard with an error screen
        notify('error', 'Could not re-read the project', res?.error)
        return
      }
      const fresh = res as BuildDetection
      // keep the choices made so far in this wizard run, refresh the rest
      const config = get().config
      set({ detection: fresh, config: config ? mergeSavedConfig(config, fresh) : defaultConfig(fresh), preflight: null })
      notify('success', 'Project re-read', `${fresh.appName} ${fresh.version} · ${fresh.packageManager}`)
      if (get().step === 2) void get().runPreflightCheck()
    } catch (e) {
      notify('error', 'Could not re-read the project', errorText(e))
    } finally {
      set({ detecting: false })
    }
  },

  setConfig: (patch) => set((s) => (s.config ? { config: { ...s.config, ...patch } } : s)),

  toggleExclusion: (path) =>
    set((s) => {
      if (!s.config) return s
      const has = s.config.excludedPaths.includes(path)
      const excludedPaths = has ? s.config.excludedPaths.filter((p) => p !== path) : [...s.config.excludedPaths, path]
      return { config: { ...s.config, excludedPaths } }
    }),

  goToStep: (n) => set({ step: n }),
  next: () => set((s) => ({ step: Math.min(4, s.step + 1) })),
  back: () => set((s) => ({ step: Math.max(0, s.step - 1) })),

  runPreflightCheck: async () => {
    const { config } = get()
    if (!config) return
    // a check started for an older config (e.g. before the export folder was
    // edited) must not overwrite the answer for the current one
    const seq = ++preflightSeq
    set({ preflighting: true })
    try {
      const result = await api.buildPreflight(config)
      if (seq === preflightSeq) set({ preflight: result, preflighting: false })
    } catch (e) {
      if (seq === preflightSeq) set({ preflighting: false })
      notify('error', 'Pre-flight check failed', errorText(e))
    }
  },

  startBuild: async () => {
    const { config, starting } = get()
    if (!config || starting) return
    set({ starting: true })
    try {
      await api.buildSaveConfig(config)
      const res = await api.buildStart(config)
      if (!res.ok) {
        notify('error', 'Build failed to start', res.error)
        return
      }
      set({ buildId: res.buildId, runState: null, logs: [], step: 3 })
    } catch (e) {
      notify('error', 'Build failed to start', errorText(e))
    } finally {
      set({ starting: false })
    }
  },

  cancelBuild: () => {
    const { buildId } = get()
    if (buildId) void api.buildCancel(buildId)
  },

  retryBuild: async () => {
    const { buildId } = get()
    if (!buildId) return
    try {
      const res = await api.buildRetryStage(buildId)
      if (res.ok) set({ buildId: res.buildId, runState: null, logs: [] })
      else notify('error', 'Could not retry the build', res.error)
    } catch (e) {
      notify('error', 'Could not retry the build', errorText(e))
    }
  },

  reset: () =>
    set({ step: 0, detection: null, detectError: null, config: null, preflight: null, buildId: null, runState: null, logs: [] }),
}))

let subscribed = false
export function subscribeBuildEvents() {
  if (subscribed) return
  subscribed = true
  api.onBuildLog((buildId: string, line: LogLine) => {
    if (useBuildSetup.getState().buildId !== buildId) return
    useBuildSetup.setState((s) => ({ logs: [...s.logs, line].slice(-2000) }))
  })
  // build:state already carries the full stage list on every stage transition,
  // so a separate build:stage handler isn't needed on the renderer side
  api.onBuildState((state: BuildRunState) => {
    if (useBuildSetup.getState().buildId !== state.buildId) return
    useBuildSetup.setState({ runState: state })
    if (state.phase === 'done') notify('success', 'Build complete', 'Your build is ready.')
    if (state.phase === 'error') notify('error', 'Build failed', state.error)
  })
}
