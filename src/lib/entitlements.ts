import { useEffect, useState } from 'react'
import { api } from './ipc'
import type { LicenseState } from '../shared/types'
import { FREE_LIMITS, GUEST_LIMITS, mapEntitlements, type EnforcedEntitlements } from '../shared/entitlements-map'

export interface Entitlements {
  loaded: boolean
  /** a paid license is active */
  licensed: boolean
  /** inside the 15-day trial */
  trial: boolean
  /** trial over and no license: nothing opens */
  locked: boolean
  /** @deprecated same as `locked` (the old guest mode is gone) */
  guest: boolean
  plan: string
  maxProjects: number
  premiumTemplates: boolean
  healthAudit: boolean
  unlimitedTerminals: boolean
  maxTerminalSessions: number
  autoStartProjects: boolean
  cloudBackup: boolean
  betaChannel: boolean
  buildAndSetup: boolean
  dataExplorer: boolean
  containers: boolean
  remoteServers: boolean
  networkControl: boolean
}

/** The backend sends "unlimited" counts as 1_000_000 (JSON has no Infinity). */
const BACKEND_UNLIMITED = 1_000_000
const count = (n: number | undefined, fallback: number) =>
  n === undefined ? fallback : n >= BACKEND_UNLIMITED ? Number.POSITIVE_INFINITY : n

function fromLimits(
  l: EnforcedEntitlements,
  flags: Pick<Entitlements, 'licensed' | 'trial' | 'locked'>,
): Entitlements {
  return {
    loaded: true,
    ...flags,
    guest: flags.locked,
    plan: l.plan,
    maxProjects: l.maxProjects,
    premiumTemplates: l.premiumTemplates,
    healthAudit: l.healthAudit,
    unlimitedTerminals: l.unlimitedTerminals,
    maxTerminalSessions: l.maxTerminalSessions,
    autoStartProjects: l.autoStartProjects,
    cloudBackup: l.cloudBackup,
    betaChannel: l.betaChannel,
    buildAndSetup: l.buildAndSetup,
    dataExplorer: l.dataExplorer,
    containers: l.containers,
    remoteServers: l.remoteServers,
    networkControl: l.networkControl,
  }
}

export const GUEST_ENTITLEMENTS: Entitlements = fromLimits(GUEST_LIMITS, { licensed: false, trial: false, locked: true })
export const FREE_ENTITLEMENTS: Entitlements = fromLimits(FREE_LIMITS, { licensed: false, trial: false, locked: false })

/** Trial over and no license. (Kept under its old name for existing callers.) */
export function isGuestLicense(state: LicenseState | null | undefined): boolean {
  return !!state?.locked
}

export function isLocked(state: LicenseState | null | undefined): boolean {
  return !!state?.locked
}

export function deriveEntitlements(state: LicenseState | null): Entitlements {
  if (!state) return { ...FREE_ENTITLEMENTS, loaded: false }
  const flags = {
    licensed: state.access === 'licensed',
    trial: state.access === 'trial',
    locked: !!state.locked,
  }
  // Prefer exactly what the backend enforces, so the UI never offers what IPC refuses.
  if (state.enforced) {
    const e = { ...FREE_LIMITS, ...state.enforced } as EnforcedEntitlements
    return fromLimits(
      {
        ...e,
        maxProjects: count(state.enforced.maxProjects, FREE_LIMITS.maxProjects),
        maxTerminalSessions: count(state.enforced.maxTerminalSessions, FREE_LIMITS.maxTerminalSessions),
      },
      flags,
    )
  }
  if (flags.locked) return GUEST_ENTITLEMENTS
  if (!state.activated || !state.valid) return { ...FREE_ENTITLEMENTS, ...flags }
  return fromLimits(mapEntitlements(state.entitlements, state.plan ?? state.tier ?? 'pro'), flags)
}

export function useEntitlements(): Entitlements {
  const [ent, setEnt] = useState<Entitlements>({ ...FREE_ENTITLEMENTS, loaded: false })
  useEffect(() => {
    let cancelled = false
    const load = () => api.getLicenseState().then((s) => !cancelled && setEnt(deriveEntitlements(s)))
    load()
    const off = api.onLicenseChanged((s) => !cancelled && setEnt(deriveEntitlements(s as LicenseState)))
    return () => {
      cancelled = true
      off()
    }
  }, [])
  return ent
}

/** Opens <server>/pricing/devflow in the browser. */
export async function openPricing(state?: LicenseState | null) {
  const s = state ?? (await api.getLicenseState())
  const url = s.pricingUrl ?? `${(s.serverUrl || 'https://devtune.app').replace(/\/+$/, '')}/pricing/devflow`
  await api.openExternal(url)
}
