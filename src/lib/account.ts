import { useEffect, useState } from 'react'
import { Crown, ShieldAlert, ShieldCheck, Sparkles, User, type LucideIcon } from 'lucide-react'
import { api } from './ipc'
import { isGuestLicense } from './entitlements'
import type { LicenseState } from '../shared/types'

export type AccountTone = 'emerald' | 'sky' | 'amber' | 'slate'

export interface AccountVisual {
  /** display name (first name, or a state label) */
  title: string
  /** badge text — plan / trial days / grace state */
  badge: string
  tone: AccountTone
  icon: LucideIcon
}

export const TONE_BADGE: Record<AccountTone, string> = {
  emerald: 'border-emerald-500/30 bg-emerald-500/10 text-emerald-400',
  sky: 'border-sky-500/30 bg-sky-500/10 text-sky-400',
  amber: 'border-amber-500/35 bg-amber-500/10 text-amber-400',
  slate: 'border-edge bg-slate-800/60 text-slate-400',
}

export const TONE_DOT: Record<AccountTone, string> = {
  emerald: 'bg-emerald-400',
  sky: 'bg-sky-400',
  amber: 'bg-amber-400',
  slate: 'bg-slate-500',
}

function cap(s: string) {
  return s.charAt(0).toUpperCase() + s.slice(1)
}

/** Plan / trial / grace presentation shared by the account menu and its trigger. */
export function accountVisual(state: LicenseState | null): AccountVisual {
  const first = state?.userName?.split(' ')[0]
  if (isGuestLicense(state)) {
    return { title: first ?? 'Trial ended', badge: 'Needs a license', tone: 'amber', icon: ShieldAlert }
  }
  if (state?.access === 'trial' && state.trial) {
    const days = state.trial.daysLeft
    return {
      title: first ?? 'Free trial',
      badge: `Trial · ${days} day${days === 1 ? '' : 's'} left`,
      tone: days <= 5 ? 'amber' : 'sky',
      icon: Sparkles,
    }
  }
  if (!state?.signedIn) {
    return { title: 'Not signed in', badge: 'Signed out', tone: 'slate', icon: User }
  }
  if (state.valid && state.inGrace) {
    return { title: first ?? cap(state.plan ?? 'Pro'), badge: 'Offline grace', tone: 'amber', icon: ShieldAlert }
  }
  if (state.valid && state.tier === 'freeapp') {
    const days = state.daysRemaining ?? 0
    return {
      title: first ?? 'Trial',
      badge: days > 0 ? `Trial · ${days} day${days === 1 ? '' : 's'} left` : 'Trial expired',
      tone: days > 0 ? 'sky' : 'slate',
      icon: Sparkles,
    }
  }
  if (state.valid && state.tier === 'trial') {
    return { title: first ?? 'Trial', badge: `${cap(state.plan ?? 'Pro')} trial`, tone: 'sky', icon: ShieldCheck }
  }
  if (state.valid) {
    return { title: first ?? cap(state.plan ?? 'Pro'), badge: cap(state.plan ?? 'Pro'), tone: 'emerald', icon: Crown }
  }
  return { title: first ?? 'Account', badge: 'Free', tone: 'slate', icon: Sparkles }
}

/** "Clark Kent" → "CK", "dev@x.io" → "D", nothing → "" */
export function accountInitials(state: LicenseState | null): string {
  const name = state?.userName?.trim()
  if (name) {
    const parts = name.split(/\s+/).filter(Boolean)
    return ((parts[0]?.[0] ?? '') + (parts.length > 1 ? (parts[parts.length - 1][0] ?? '') : '')).toUpperCase()
  }
  const email = state?.email?.trim()
  return email ? email[0].toUpperCase() : ''
}

/** Live license state (null until the first read resolves). */
export function useLicenseState(): [LicenseState | null, (s: LicenseState) => void] {
  const [state, setState] = useState<LicenseState | null>(null)
  useEffect(() => {
    let cancelled = false
    api.getLicenseState().then((s) => {
      if (!cancelled) setState(s)
    })
    const off = api.onLicenseChanged((s) => {
      if (!cancelled) setState(s as LicenseState)
    })
    return () => {
      cancelled = true
      off()
    }
  }, [])
  return [state, setState]
}
