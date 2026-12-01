/**
 * Network page logic shared by the components in this folder (kept out of the
 * .tsx component files so React Fast Refresh can hot-swap them).
 */
import { useMemo, useState } from 'react'
import { api } from '../../lib/ipc'
import { notify } from '../../state/notifications'
import { useNet } from '../../state/network'
import type { AdapterKind, AppPolicy, NetActionResult, NetAdapter, NetAppUsage, NetEngineStatus, NetRule } from '../../shared/network'

// ---------- adapters ----------

export const ADAPTER_VAR: Record<AdapterKind, string> = {
  ethernet: 'var(--net-ethernet)',
  wifi: 'var(--net-wifi)',
  cellular: 'var(--net-cellular)',
  vpn: 'var(--net-vpn)',
  virtual: 'var(--net-other)',
  loopback: 'var(--net-other)',
  other: 'var(--net-other)',
}

export const KIND_LABEL: Record<AdapterKind, string> = {
  ethernet: 'Ethernet',
  wifi: 'Wi-Fi',
  cellular: 'Cellular',
  vpn: 'VPN',
  virtual: 'Virtual',
  loopback: 'Loopback',
  other: 'Network',
}

/** Distinct colors when two adapters share a kind (e.g. two Ethernet ports). */
export function adapterColor(adapter: NetAdapter, all: NetAdapter[]): string {
  const same = all.filter((a) => a.kind === adapter.kind)
  if (same.length < 2 || same[0].id === adapter.id) return ADAPTER_VAR[adapter.kind]
  const extra = ['var(--net-vpn)', 'var(--net-other)', 'var(--net-up)']
  return extra[(same.findIndex((a) => a.id === adapter.id) - 1) % extra.length]
}

// ---------- engine ----------

export type Tone = 'emerald' | 'amber' | 'slate' | 'accent' | 'rose'
export type EngineAction = 'install' | 'start' | 'update' | 'repair'

export interface EngineView {
  key: string
  tone: Tone
  pill: string
  title: string
  body: string
  action?: EngineAction
  busy?: boolean
}

export const DRIVER_HINT = 'Needs the WinDivert driver — it may have been blocked by your antivirus.'

export function engineView(status: NetEngineStatus | null): EngineView | null {
  if (!status) return null
  if (!status.platformSupported) {
    return {
      key: 'unsupported',
      tone: 'slate',
      pill: 'Unsupported',
      title: 'Network control isn’t available on this system',
      body: 'Per-app limits, blocking and routing need Windows 10 or later.',
    }
  }
  switch (status.service) {
    case 'not-installed':
      return {
        key: 'not-installed',
        tone: 'accent',
        pill: 'Monitoring only',
        title: 'Turn on full network control',
        body: 'Right now DevFlow can only count each app’s connections. Install the background network engine to see live per-app speeds and to limit, block and route apps — including automatic rules. Windows will ask for administrator permission once.',
        action: 'install',
      }
    case 'stopped':
      return {
        key: 'stopped',
        tone: 'amber',
        pill: 'Engine stopped',
        title: 'The network engine is stopped',
        body: 'Monitoring is limited to connection counts, and your limits, blocks and rules are paused until it runs again.',
        action: 'start',
      }
    case 'starting':
      return { key: 'starting', tone: 'amber', pill: 'Starting…', title: 'Starting the network engine…', body: 'This takes a few seconds.', busy: true }
    case 'unknown':
      return {
        key: 'unknown',
        tone: 'amber',
        pill: 'Status unknown',
        title: 'Couldn’t reach the network engine',
        body: status.message ?? 'Monitoring is limited to connection counts until the engine responds.',
        action: 'start',
      }
    case 'running':
      break
  }
  if (status.serviceOutdated) {
    return {
      key: `outdated-${status.serviceVersion ?? ''}`,
      tone: 'amber',
      pill: 'Update needed',
      title: 'Update the network engine',
      body: 'The installed engine is older than this version of DevFlow. Update it to keep limits and rules working (administrator permission required).',
      action: 'update',
    }
  }
  if (status.capabilities.backend === 'native' || status.driver === 'missing' || status.driver === 'error') {
    return {
      key: `basic-${status.driver}`,
      tone: 'amber',
      pill: 'Basic mode',
      title: 'Running in basic mode',
      body: 'Live per-app speeds, blocking and upload limits work. Download limits and choosing a connection per app need the WinDivert driver — it may have been blocked or quarantined by your antivirus. Allow it there, then repair the engine.',
      action: 'repair',
    }
  }
  return {
    key: 'full',
    tone: 'emerald',
    pill: 'Full control',
    title: 'Network engine running',
    body: 'Live per-app speeds, limits, blocking, per-app connections and rules are all active.',
  }
}

/** Runs the engine action (UAC for install/update/repair) and reports the result. */
export function useEngineAction() {
  const [busy, setBusy] = useState(false)
  const refreshStatus = useNet((s) => s.refreshStatus)
  async function run(action: EngineAction) {
    setBusy(true)
    try {
      const res = action === 'start' ? await api.netStartService() : await api.netInstallService()
      if (res.ok) {
        notify(
          'success',
          action === 'start' ? 'Network engine started' : action === 'install' ? 'Network engine installed' : 'Network engine updated',
          'Per-app speeds, limits and rules are now live.',
        )
      } else {
        notify('error', 'Network engine', res.error ?? 'The action did not complete.')
      }
    } catch (err) {
      notify('error', 'Network engine', String(err))
    } finally {
      setBusy(false)
      await refreshStatus()
    }
  }
  return { busy, run }
}

// ---------- apps & policies ----------

export function synthFromPolicy(p: AppPolicy): NetAppUsage {
  const exe = p.path.split('\\').pop() ?? p.appId
  return {
    id: p.appId,
    name: p.name ?? exe.replace(/\.exe$/i, ''),
    path: p.path,
    exe,
    pids: [],
    connections: 0,
    remoteHosts: 0,
    rateDown: 0,
    rateUp: 0,
    totalDown: 0,
    totalUp: 0,
    todayDown: 0,
    todayUp: 0,
    adapters: [],
    lastSeen: 0,
    running: false,
    effective: null,
  }
}

/** Live apps + apps that only exist as a saved policy (not running / added by path). */
export function useAppRows(): NetAppUsage[] {
  const apps = useNet((s) => s.apps)
  const policies = useNet((s) => s.policies)
  return useMemo(() => {
    const ids = new Set(apps.map((a) => a.id))
    const extra = Object.values(policies)
      .filter((p) => !ids.has(p.appId))
      .map(synthFromPolicy)
    return [...apps, ...extra]
  }, [apps, policies])
}

export interface AppControl {
  blocked: boolean
  limitDown: number | null
  limitUp: number | null
  adapterId: string | null
  /** values come from the saved policy because the engine isn't applying them */
  pending: boolean
  rules: NetRule[]
}

export function appControl(app: NetAppUsage, policy: AppPolicy | undefined, rules: NetRule[]): AppControl {
  const ruleHits = rules.filter((r) => r.active && (r.activeApps ?? []).includes(app.id))
  if (app.effective) {
    return {
      blocked: app.effective.blocked,
      limitDown: app.effective.limitDown,
      limitUp: app.effective.limitUp,
      adapterId: app.effective.adapterId,
      pending: false,
      rules: ruleHits,
    }
  }
  return {
    blocked: !!policy?.blocked,
    limitDown: policy?.limitDown ?? null,
    limitUp: policy?.limitUp ?? null,
    adapterId: policy?.adapterId ?? null,
    pending: !!policy,
    rules: ruleHits,
  }
}

export function resultMessage(res: NetActionResult, okTitle: string, pendingTitle = 'Saved') {
  if (res.needsService) {
    notify('info', pendingTitle, 'It applies as soon as the network engine is running.')
    return true
  }
  if (res.ok) {
    notify('success', okTitle)
    return true
  }
  notify('error', 'Couldn’t apply the change', res.error)
  return false
}
