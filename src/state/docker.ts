/**
 * Containers page state: Docker overview + lists, live stats with short
 * history (sparklines / charts) and per-container busy flags.
 *
 * Live data is ref-counted: `useDockerLive()` (lists + `onDockerChanged`) and
 * `useDockerStats()` (2 s `dockerStats` polling while the window is visible)
 * only run while some screen that needs them is mounted.
 */
import { useEffect } from 'react'
import { create } from 'zustand'
import { api } from '../lib/ipc'
import { notify } from './notifications'
import { dockerWriteBlocked, useRemote } from './remote'
import type {
  ComposeProjectInfo,
  ContainerAction,
  ContainerStats,
  ContainerSummary,
  DockerOverview,
  ImageInfo,
  NetworkInfo,
  VolumeInfo,
} from '../shared/data'

export type DockerListKind = 'containers' | 'images' | 'volumes' | 'networks' | 'compose'
const ALL_KINDS: DockerListKind[] = ['containers', 'images', 'volumes', 'networks', 'compose']

export interface StatSample {
  t: number
  cpu: number
  mem: number
  memLimit: number
  /** bytes/s, derived from the previous sample */
  rxRate: number
  txRate: number
  readRate: number
  writeRate: number
  pids: number
}

export const STATS_HISTORY = 45
const STATS_INTERVAL_MS = 2000

interface DockerState {
  overview: DockerOverview | null
  overviewError: string | null
  containers: ContainerSummary[]
  images: ImageInfo[]
  volumes: VolumeInfo[]
  networks: NetworkInfo[]
  compose: ComposeProjectInfo[]
  loaded: Record<DockerListKind, boolean>
  errors: Partial<Record<DockerListKind, string>>
  /** first overview answered */
  ready: boolean
  refreshing: boolean
  stats: Record<string, ContainerStats>
  history: Record<string, StatSample[]>
  /** container id → action in flight */
  busy: Record<string, ContainerAction | 'compose' | undefined>
  refresh: (kinds?: DockerListKind[]) => Promise<void>
  /** the Docker context changed (this computer ↔ a remote host): drop everything and reload */
  resetForContext: () => Promise<void>
  act: (id: string, action: ContainerAction, label?: string) => Promise<boolean>
  setBusy: (id: string, action: DockerState['busy'][string]) => void
}

const errText = (e: unknown) => (e instanceof Error ? e.message : String(e))

const LOADERS: { [K in DockerListKind]: () => Promise<DockerState[K]> } = {
  containers: () => api.dockerContainersAll(),
  images: () => api.dockerImages(),
  volumes: () => api.dockerVolumes(),
  networks: () => api.dockerNetworks(),
  compose: () => api.dockerComposeProjects(),
}

let refreshSeq = 0
/**
 * Bumped whenever the Docker context (this computer ↔ a remote host) changes:
 * any request started for the previous engine is dropped when it answers, so
 * the slower engine's late reply can never overwrite the new engine's data.
 */
let ctxGen = 0
/** newest refresh that asked for each piece — an older reply never overwrites a newer one */
const latestReq: Partial<Record<DockerListKind | 'overview', number>> = {}

const EMPTY_DATA = (): Partial<DockerState> => ({
  overview: null,
  overviewError: null,
  containers: [],
  images: [],
  volumes: [],
  networks: [],
  compose: [],
  loaded: { containers: false, images: false, volumes: false, networks: false, compose: false },
  errors: {},
  ready: false,
  refreshing: false,
  stats: {},
  history: {},
  busy: {},
})

export const useDocker = create<DockerState>((set, get) => ({
  overview: null,
  overviewError: null,
  containers: [],
  images: [],
  volumes: [],
  networks: [],
  compose: [],
  loaded: { containers: false, images: false, volumes: false, networks: false, compose: false },
  errors: {},
  ready: false,
  refreshing: false,
  stats: {},
  history: {},
  busy: {},

  refresh: async (kinds = ALL_KINDS) => {
    const gen = ctxGen
    const seq = ++refreshSeq
    latestReq.overview = seq
    for (const k of kinds) latestReq[k] = seq
    const stale = () => gen !== ctxGen
    const done = () => {
      if (!stale() && seq === refreshSeq) set({ refreshing: false })
    }
    set({ refreshing: true })
    let overview: DockerOverview | null = null
    try {
      overview = await api.dockerOverview()
    } catch (e) {
      if (!stale() && latestReq.overview === seq) set({ overviewError: errText(e), ready: true })
      done()
      return
    }
    if (stale()) return
    if (latestReq.overview === seq) set({ overview, overviewError: null, ready: true })
    if (!overview.status.running) {
      if (latestReq.overview === seq)
        set({
          containers: [],
          images: [],
          volumes: [],
          networks: [],
          compose: [],
          stats: {},
          loaded: { containers: false, images: false, volumes: false, networks: false, compose: false },
          errors: {},
        })
      done()
      return
    }
    await Promise.all(
      kinds.map(async (k) => {
        try {
          const data = await LOADERS[k]()
          if (stale() || latestReq[k] !== seq) return
          set((s) => ({ [k]: data, loaded: { ...s.loaded, [k]: true }, errors: { ...s.errors, [k]: undefined } }) as Partial<DockerState>)
        } catch (e) {
          if (stale() || latestReq[k] !== seq) return
          set((s) => ({ loaded: { ...s.loaded, [k]: true }, errors: { ...s.errors, [k]: errText(e) } }))
        }
      }),
    )
    done()
  },

  setBusy: (id, action) => set((s) => ({ busy: { ...s.busy, [id]: action } })),

  resetForContext: async () => {
    ctxGen++
    refreshSeq++
    set(EMPTY_DATA())
    await get().refresh()
  },

  act: async (id, action, label) => {
    if (dockerWriteBlocked()) return false
    const { setBusy } = get()
    setBusy(id, action)
    try {
      const res = await api.dockerAction(id, action)
      if (!res.ok) {
        notify('error', `Could not ${action} ${label ?? 'container'}`, res.error)
        return false
      }
      return true
    } catch (e) {
      notify('error', `Could not ${action} ${label ?? 'container'}`, errText(e))
      return false
    } finally {
      setBusy(id, undefined)
      void get().refresh(['containers', 'compose', 'networks', 'volumes', 'images'])
    }
  },
}))

// ------------------------------------------------------------------ live lists

let liveRefs = 0
let liveOff: (() => void) | null = null
let liveTimer: ReturnType<typeof setTimeout> | null = null
let livePoll: ReturnType<typeof setInterval> | null = null

function scheduleRefresh() {
  if (liveTimer) clearTimeout(liveTimer)
  liveTimer = setTimeout(() => {
    liveTimer = null
    void useDocker.getState().refresh()
  }, 250)
}

/** Keeps the overview + lists fresh while mounted (docker events + a slow safety poll). */
export function useDockerLive() {
  useEffect(() => {
    liveRefs++
    if (liveRefs === 1) {
      void useDocker.getState().refresh()
      const offChanged = api.onDockerChanged(scheduleRefresh)
      const offCtx = api.onDockerContextChanged(() => void useDocker.getState().resetForContext())
      liveOff = () => {
        offChanged()
        offCtx()
      }
      // relative "Up 3 hours" texts and anything docker events missed
      livePoll = setInterval(() => {
        if (document.visibilityState === 'visible') void useDocker.getState().refresh(['containers', 'compose'])
      }, 20_000)
    }
    return () => {
      liveRefs--
      if (liveRefs === 0) {
        liveOff?.()
        liveOff = null
        if (liveTimer) clearTimeout(liveTimer)
        liveTimer = null
        if (livePoll) clearInterval(livePoll)
        livePoll = null
      }
    }
  }, [])
}

// The context can also change while no Containers screen is mounted (Servers →
// "Open Docker", the backend falling back to this computer when a host drops).
// Drop the old engine's data then, so the next visit never flashes it.
useRemote.subscribe((s, prev) => {
  if (s.context === prev.context || liveRefs > 0) return
  ctxGen++
  refreshSeq++
  useDocker.setState(EMPTY_DATA())
})

// ------------------------------------------------------------------ live stats

let statsRefs = 0
let statsTimer: ReturnType<typeof setTimeout> | null = null
let statsInFlight = false

/** Folds one `dockerStats` answer into the store (rates from the previous sample). */
function applyStats(list: ContainerStats[]) {
  const t = Date.now()
  const prevStats = useDocker.getState().stats
  const prevHist = useDocker.getState().history
  const stats: Record<string, ContainerStats> = {}
  const history: Record<string, StatSample[]> = {}
  for (const s of list) {
    stats[s.id] = s
    const prev = prevStats[s.id]
    const hist = prevHist[s.id] ?? []
    const last = hist[hist.length - 1]
    const dt = last ? Math.max(0.5, (t - last.t) / 1000) : STATS_INTERVAL_MS / 1000
    const rate = (now: number, before: number | undefined) => (before == null || now < before ? 0 : (now - before) / dt)
    const sample: StatSample = {
      t,
      cpu: s.cpuPercent,
      mem: s.memBytes,
      memLimit: s.memLimitBytes,
      rxRate: rate(s.netRxBytes, prev?.netRxBytes),
      txRate: rate(s.netTxBytes, prev?.netTxBytes),
      readRate: rate(s.blockReadBytes, prev?.blockReadBytes),
      writeRate: rate(s.blockWriteBytes, prev?.blockWriteBytes),
      pids: s.pids,
    }
    history[s.id] = [...hist, sample].slice(-STATS_HISTORY)
  }
  useDocker.setState({ stats, history })
}

async function sampleStats() {
  if (statsTimer) clearTimeout(statsTimer)
  statsTimer = null
  if (statsRefs <= 0) return
  const st = useDocker.getState()
  if (document.visibilityState === 'visible' && st.overview?.status.running && !statsInFlight) {
    statsInFlight = true
    const gen = ctxGen
    try {
      const list = await api.dockerStats()
      // the engine changed while sampling — those numbers belong to the previous one
      if (gen === ctxGen && statsRefs > 0) applyStats(list)
    } catch {
      /* engine went away — the overview refresh surfaces it */
    } finally {
      statsInFlight = false
    }
  }
  // exactly one pending timer: a remount while a sample was in flight already
  // scheduled one, so replace it instead of starting a second loop
  if (statsTimer) clearTimeout(statsTimer)
  statsTimer = statsRefs > 0 ? setTimeout(sampleStats, STATS_INTERVAL_MS) : null
}

/** Polls `dockerStats` every 2 s while mounted and the window is visible. */
export function useDockerStats() {
  useEffect(() => {
    statsRefs++
    if (statsRefs === 1) void sampleStats()
    const onVis = () => {
      if (document.visibilityState === 'visible' && statsRefs > 0 && !statsTimer && !statsInFlight) void sampleStats()
    }
    document.addEventListener('visibilitychange', onVis)
    return () => {
      document.removeEventListener('visibilitychange', onVis)
      statsRefs--
      if (statsRefs === 0 && statsTimer) {
        clearTimeout(statsTimer)
        statsTimer = null
      }
    }
  }, [])
}
