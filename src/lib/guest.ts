import { useCallback, useEffect, useState } from 'react'
import { api } from './ipc'
import { isLocked } from './entitlements'
import type { LicenseState } from '../shared/types'

/**
 * The old browse-only guest mode became the 15-day trial, so this hook now
 * only reports "locked" (trial over, no license). The lock screen in
 * LoginGate takes over the whole window then; nothing here signs anyone out.
 */
export function useGuestLock() {
  const [isGuest, setIsGuest] = useState(false)

  useEffect(() => {
    let cancelled = false
    const load = () => api.getLicenseState().then((s) => !cancelled && setIsGuest(isLocked(s)))
    load()
    const off = api.onLicenseChanged((s) => !cancelled && setIsGuest(isLocked(s as LicenseState)))
    return () => {
      cancelled = true
      off()
    }
  }, [])

  /** Kept for callers; the lock screen is already showing when this matters. */
  const returnToSignIn = useCallback(async () => {}, [])

  /** Returns true when the action is blocked because DevFlow is locked. */
  const guardGuest = useCallback(
    (e?: { preventDefault?: () => void }) => {
      if (!isGuest) return false
      e?.preventDefault?.()
      return true
    },
    [isGuest],
  )

  return { isGuest, returnToSignIn, guardGuest }
}
