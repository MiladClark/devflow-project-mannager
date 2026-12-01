/**
 * Remote hosts (SSH): saved hosts, live connection status, the Docker context
 * and the connect flow with host-key verification (first use / changed key).
 */
import { useEffect } from 'react'
import { create } from 'zustand'
import { api } from '../lib/ipc'
import { notify } from './notifications'
import type { HostKeyInfo, HostStatus, RemoteHost, RemoteHostInput } from '../shared/remote'

export const errText = (e: unknown) => (e instanceof Error ? e.message : typeof e === 'string' ? e : String(e))

export function inputFromHost(h: RemoteHost): RemoteHostInput {
  return {
    id: h.id,
    name: h.name,
    host: h.host,
    port: h.port,
    user: h.user,
    auth: h.auth,
    keyPath: h.keyPath,
    environment: h.environment,
    readOnly: h.readOnly,
    tags: h.tags,
  }
}

export interface TrustPrompt {
  host: RemoteHost
  key: HostKeyInfo
}

interface RemoteState {
  hosts: RemoteHost[]
  loaded: boolean
  error: string | null
  status: Record<string, HostStatus>
  /** Docker context (null = this computer) */
  context: string | null
  /** host id → connect/disconnect in flight */
  busy: Record<string, boolean>
  /** Docker engine switch in flight: target host id, null = this computer, undefined = none */
  switching: string | null | undefined
  trust: TrustPrompt | null
  load: () => Promise<void>
  setStatus: (s: HostStatus) => void
  connect: (id: string) => Promise<boolean>
  disconnect: (id: string) => Promise<void>
  /** switch the Containers workspace; connects the host first when needed. One switch at a time — false while another runs. */
  setContext: (id: string | null) => Promise<boolean>
  answerTrust: (accepted: boolean) => void
}

let trustResolve: ((ok: boolean) => void) | null = null
/** newest load() — an older, slower reply must not overwrite newer hosts/status */
let loadSeq = 0
/**
 * bumped whenever the Docker context is set (switch / backend event): a load() that was already
 * in flight (e.g. the one connect() fires) must not revert it to the context it read before
 */
let ctxSeq = 0
const contextSet = (id: string | null) => {
  ctxSeq++
  useRemote.setState({ context: id })
}

export const useRemote = create<RemoteState>((set, get) => ({
  hosts: [],
  loaded: false,
  error: null,
  status: {},
  context: null,
  busy: {},
  switching: undefined,
  trust: null,

  load: async () => {
    const seq = ++loadSeq
    const ctxAt = ctxSeq
    try {
      const [hosts, status, context] = await Promise.all([api.remoteHosts(), api.remoteStatus(), api.dockerContext()])
      if (seq !== loadSeq) return
      set({ hosts, status: Object.fromEntries(status.map((s) => [s.id, s])), ...(ctxAt === ctxSeq ? { context } : {}), loaded: true, error: null })
    } catch (e) {
      if (seq !== loadSeq) return
      set({ error: errText(e), loaded: true })
    }
  },

  setStatus: (s) => set((st) => ({ status: { ...st.status, [s.id]: s } })),

  connect: async (id) => {
    const host = get().hosts.find((h) => h.id === id)
    if (!host) return false
    if (get().status[id]?.state === 'connected') return true
    set((s) => ({ busy: { ...s.busy, [id]: true } }))
    try {
      // first use: show the key before any connection is attempted
      if (!host.hostKeyFingerprint && !(await verifyHostKey(host))) return false
      let st = await api.remoteConnect(id)
      get().setStatus(st)
      if (st.state !== 'connected' && st.error && /host key/i.test(st.error)) {
        const fresh = get().hosts.find((h) => h.id === id) ?? host
        if (!(await verifyHostKey(fresh))) return false
        st = await api.remoteConnect(id)
        get().setStatus(st)
      }
      if (st.state !== 'connected') {
        notify('error', `Could not connect to ${host.name}`, st.error ?? undefined)
        return false
      }
      void get().load()
      return true
    } catch (e) {
      notify('error', `Could not connect to ${host.name}`, errText(e))
      return false
    } finally {
      set((s) => ({ busy: { ...s.busy, [id]: false } }))
    }
  },

  disconnect: async (id) => {
    set((s) => ({ busy: { ...s.busy, [id]: true } }))
    try {
      const st = await api.remoteDisconnect(id)
      get().setStatus(st)
    } catch (e) {
      notify('error', 'Could not disconnect', errText(e))
    } finally {
      set((s) => ({ busy: { ...s.busy, [id]: false } }))
    }
  },

  setContext: async (id) => {
    if (get().switching !== undefined) return false
    set({ switching: id })
    try {
      if (id && get().status[id]?.state !== 'connected' && !(await get().connect(id))) return false
      const res = await api.dockerSetContext(id)
      if (!res.ok) {
        notify('error', 'Could not switch the Docker engine', res.error)
        return false
      }
      contextSet(id)
      return true
    } catch (e) {
      notify('error', 'Could not switch the Docker engine', errText(e))
      return false
    } finally {
      set({ switching: undefined })
    }
  },

  answerTrust: (accepted) => {
    set({ trust: null })
    trustResolve?.(accepted)
    trustResolve = null
  },
}))

/**
 * Fetch the key the server presents and — when it's unknown or changed — ask
 * the user (HostKeyDialog). Pins it on acceptance. Never auto-accepts.
 */
export async function verifyHostKey(host: RemoteHost): Promise<boolean> {
  let res
  try {
    res = await api.remoteTest(inputFromHost(host))
  } catch (e) {
    notify('error', `Could not reach ${host.name}`, errText(e))
    return false
  }
  if (!res.hostKey) {
    const keyProblem = !!res.error && /host key/i.test(res.error)
    notify('error', keyProblem ? `Can’t verify the host key of ${host.name}` : `Could not reach ${host.name}`, res.error)
    // no connection was attempted, so no status event follows — keep the reason on the server's
    // card / dashboard (e.g. a SHA-1-only server) instead of a silent "Disconnected"
    const cur = useRemote.getState().status[host.id]
    if (cur?.state !== 'connected')
      useRemote.getState().setStatus({ id: host.id, state: 'error', latencyMs: null, error: res.error ?? 'The server could not be reached', tunnels: cur?.tunnels ?? [], connectedAt: null })
    return false
  }
  if (res.hostKey.known && !res.hostKey.changed && !res.needsHostKeyTrust) return true
  const accepted = await new Promise<boolean>((resolve) => {
    trustResolve?.(false)
    trustResolve = resolve
    useRemote.setState({ trust: { host, key: res.hostKey as HostKeyInfo } })
  })
  if (!accepted) return false
  const t = await api.remoteTrustHostKey(host.id, res.hostKey.fingerprint)
  if (!t.ok) {
    notify('error', 'Could not trust the host key', t.error)
    return false
  }
  notify('success', `Host key trusted for ${host.name}`, `${res.hostKey.algorithm} ${res.hostKey.fingerprint}`)
  await useRemote.getState().load()
  return true
}

let liveRefs = 0
let offs: (() => void)[] = []

/** Loads hosts once and keeps status / docker context live while mounted (the sidebar keeps it on). */
export function useRemoteLive() {
  useEffect(() => {
    liveRefs++
    if (liveRefs === 1) {
      void useRemote.getState().load()
      offs = [
        api.onRemoteStatus((s) => useRemote.getState().setStatus(s)),
        api.onDockerContextChanged((id) => contextSet(id)),
      ]
    }
    return () => {
      liveRefs--
      if (liveRefs === 0) {
        offs.forEach((o) => o())
        offs = []
      }
    }
  }, [])
}

/**
 * Containers writes on a read-only remote host are refused up front (the
 * backend refuses them too) — returns true and explains when blocked.
 */
export function dockerWriteBlocked(): boolean {
  const { context, hosts } = useRemote.getState()
  const host = context ? hosts.find((h) => h.id === context) : undefined
  if (!host?.readOnly) return false
  notify('warn', `${host.name} is read-only`, 'Container, image, volume and compose changes are disabled. Turn off read-only in the server settings to allow them.')
  return true
}

export function useHost(id: string | null | undefined) {
  return useRemote((s) => (id ? s.hosts.find((h) => h.id === id) : undefined))
}

export function useHostState(id: string | null | undefined) {
  return useRemote((s) => (id ? (s.status[id]?.state ?? 'disconnected') : 'disconnected'))
}
