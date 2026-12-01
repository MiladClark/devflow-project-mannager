import { useEffect } from 'react'
import { create } from 'zustand'
import { api } from '../lib/ipc'
import type { RateUnit } from '../lib/net-format'
import type {
  AppPolicy,
  NetAdapter,
  NetAppUsage,
  NetCapabilities,
  NetEngineStatus,
  NetRule,
  NetSettings,
  NetSnapshot,
} from '../shared/network'

export const HISTORY_LEN = 60
export const APP_SPARK_LEN = 30

/** One chart sample: `d:<adapterId>` / `u:<adapterId>` rates plus totals. */
export type HistoryPoint = { t: number; down: number; up: number } & Record<string, number>

export interface AppSpark {
  d: number[]
  u: number[]
}

const UNIT_KEY = 'devflow-net-rate-unit'
const BANNER_KEY = 'devflow-net-banner-dismissed'

function readUnit(): RateUnit {
  try {
    return localStorage.getItem(UNIT_KEY) === 'bits' ? 'bits' : 'bytes'
  } catch {
    return 'bytes'
  }
}

function readBanner(): string | null {
  try {
    return localStorage.getItem(BANNER_KEY)
  } catch {
    return null
  }
}

interface NetState {
  loaded: boolean
  error: string | null
  status: NetEngineStatus | null
  adapters: NetAdapter[]
  apps: NetAppUsage[]
  policies: Record<string, AppPolicy>
  rules: NetRule[]
  settings: NetSettings | null
  snapshot: NetSnapshot | null
  history: HistoryPoint[]
  sparks: Record<string, AppSpark>
  unit: RateUnit
  /** banner key (engine state) the user dismissed — a new state shows it again */
  bannerDismissed: string | null
  /** app whose policy drawer is open (shared so Overview rows can open it) */
  editingAppId: string | null

  load: () => Promise<void>
  refreshStatus: () => Promise<void>
  refreshAdapters: () => Promise<void>
  refreshPolicies: () => Promise<void>
  refreshRules: () => Promise<void>
  applySnapshot: (snap: NetSnapshot) => void
  setStatus: (status: NetEngineStatus) => void
  setUnit: (unit: RateUnit) => void
  dismissBanner: (key: string | null) => void
  setEditingApp: (id: string | null) => void
}

async function safe<T>(p: Promise<T>, fallback: T): Promise<T> {
  try {
    return await p
  } catch {
    return fallback
  }
}

export const useNet = create<NetState>((set, get) => ({
  loaded: false,
  error: null,
  status: null,
  adapters: [],
  apps: [],
  policies: {},
  rules: [],
  settings: null,
  snapshot: null,
  history: [],
  sparks: {},
  unit: readUnit(),
  bannerDismissed: readBanner(),
  editingAppId: null,

  load: async () => {
    try {
      const [status, adapters, apps, policies, rules, settings] = await Promise.all([
        api.netStatus(),
        api.netAdapters(),
        safe(api.netApps(), [] as NetAppUsage[]),
        safe(api.netPolicies(), [] as AppPolicy[]),
        safe(api.netRules(), [] as NetRule[]),
        safe(api.netSettings(), null),
      ])
      set({
        loaded: true,
        error: null,
        status,
        adapters,
        // keep live apps if a snapshot already arrived while loading
        apps: get().snapshot ? get().apps : apps,
        policies: Object.fromEntries(policies.map((p) => [p.appId, p])),
        rules: [...rules].sort((a, b) => a.priority - b.priority),
        settings,
      })
    } catch (err) {
      set({ loaded: true, error: err instanceof Error ? err.message : String(err) })
    }
  },

  refreshStatus: async () => {
    const status = await safe(api.netStatus(), get().status)
    if (status) set({ status })
  },

  refreshAdapters: async () => {
    const adapters = await safe(api.netAdapters(), get().adapters)
    set({ adapters })
  },

  refreshPolicies: async () => {
    const policies = await safe(api.netPolicies(), Object.values(get().policies))
    set({ policies: Object.fromEntries(policies.map((p) => [p.appId, p])) })
  },

  refreshRules: async () => {
    const rules = await safe(api.netRules(), get().rules)
    set({ rules: [...rules].sort((a, b) => a.priority - b.priority) })
  },

  applySnapshot: (snap) => {
    const st = get()
    // adapters: merge live counters into the richer adapter records
    const traffic = new Map(snap.adapters.map((a) => [a.id, a]))
    const adapters = st.adapters.map((a) => {
      const t = traffic.get(a.id)
      return t ? { ...a, rxRate: t.rxRate, txRate: t.txRate, rxBytes: t.rxBytes, txBytes: t.txBytes, status: t.status } : a
    })

    const point = { t: snap.ts, down: snap.totalDown, up: snap.totalUp } as HistoryPoint
    for (const a of snap.adapters) {
      point[`d:${a.id}`] = a.rxRate
      point[`u:${a.id}`] = a.txRate
    }
    const history = [...st.history, point].slice(-HISTORY_LEN)

    const sparks: Record<string, AppSpark> = {}
    for (const app of snap.apps) {
      const prev = st.sparks[app.id]
      sparks[app.id] = {
        d: [...(prev?.d ?? []), app.rateDown].slice(-APP_SPARK_LEN),
        u: [...(prev?.u ?? []), app.rateUp].slice(-APP_SPARK_LEN),
      }
    }

    // apps that dropped out of the stream (exited) stay listed as not running
    const live = new Set(snap.apps.map((a) => a.id))
    const gone = st.apps
      .filter((a) => !live.has(a.id))
      .map((a) => ({ ...a, running: false, rateDown: 0, rateUp: 0, connections: 0 }))

    // rule runtime (active / which apps) comes with every snapshot
    const activeById = new Map(snap.activeRules.map((r) => [r.id, r]))
    const rules = st.rules.map((r) => {
      const a = activeById.get(r.id)
      const wasActive = !!r.active
      return {
        ...r,
        active: !!a,
        activeApps: a?.apps ?? [],
        lastTriggeredAt: a && !wasActive ? Math.max(r.lastTriggeredAt ?? 0, a.since) : r.lastTriggeredAt,
      }
    })

    set({ snapshot: snap, adapters, history, sparks, apps: [...snap.apps, ...gone], rules })
  },

  setStatus: (status) => set({ status }),

  setUnit: (unit) => {
    try {
      localStorage.setItem(UNIT_KEY, unit)
    } catch {
      /* ignore */
    }
    set({ unit })
  },

  dismissBanner: (key) => {
    try {
      if (key) localStorage.setItem(BANNER_KEY, key)
      else localStorage.removeItem(BANNER_KEY)
    } catch {
      /* ignore */
    }
    set({ bannerDismissed: key })
  },

  setEditingApp: (id) => set({ editingAppId: id }),
}))

/** Subscribes the Network page to the 1 s stats stream + engine status while mounted. */
export function useNetworkLive() {
  useEffect(() => {
    const st = useNet.getState()
    void st.load()
    void api.netWatch(true)
    const offStats = api.onNetStats((snap) => useNet.getState().applySnapshot(snap))
    const offStatus = api.onNetStatus((status) => {
      const prev = useNet.getState().status
      useNet.getState().setStatus(status)
      // engine came up / changed mode → capabilities and runtime fields change
      if (prev?.service !== status.service || prev?.capabilities.backend !== status.capabilities.backend) {
        void useNet.getState().refreshAdapters()
        void useNet.getState().refreshRules()
      }
    })
    // adapters carry slow-changing fields (latency, IPs, internet probe) not in the stream
    const slow = setInterval(() => void useNet.getState().refreshAdapters(), 8000)
    return () => {
      clearInterval(slow)
      offStats()
      offStatus()
      void api.netWatch(false)
    }
  }, [])
}

const NO_CAPS: NetCapabilities = {
  monitor: false,
  block: false,
  limit: false,
  route: false,
  adapters: false,
  limitDownload: false,
  backend: null,
}

/** Capabilities with safe defaults while the status is loading. */
export function useNetCaps(): NetCapabilities & { running: boolean } {
  const status = useNet((s) => s.status)
  const caps = status?.capabilities ?? NO_CAPS
  return { ...NO_CAPS, ...caps, running: status?.service === 'running' }
}
