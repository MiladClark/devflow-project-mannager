import { useEffect, useState } from 'react'
import { Clock } from 'lucide-react'
import { api } from '../lib/ipc'
import { openPricing } from '../lib/entitlements'
import type { LicenseState } from '../shared/types'

/**
 * Trial banner: how many of the 15 free days are left, with a way to buy.
 * Quiet until the last five days, then it says so in amber.
 * (Kept under its old name, GuestBanner, so the layout import stays put.)
 */
export function GuestBanner() {
  const [state, setState] = useState<LicenseState | null>(null)

  useEffect(() => {
    let cancelled = false
    api.getLicenseState().then((s) => !cancelled && setState(s))
    const off = api.onLicenseChanged((s) => !cancelled && setState(s as LicenseState))
    return () => {
      cancelled = true
      off()
    }
  }, [])

  if (state?.access !== 'trial' || !state.trial) return null
  const left = state.trial.daysLeft
  const urgent = left <= 5

  return (
    <div
      className={`flex flex-wrap items-center justify-between gap-3 border-b px-4 py-2 text-sm ${
        urgent ? 'border-amber-500/25 bg-amber-500/10 text-slate-200' : 'border-slate-700/50 bg-slate-800/30 text-slate-300'
      }`}
    >
      <p className="flex min-w-0 items-center gap-2">
        <Clock size={15} className={urgent ? 'shrink-0 text-amber-300' : 'shrink-0 text-accent'} />
        <span>
          <span className={urgent ? 'font-medium text-amber-200' : 'font-medium text-white'}>
            Free trial: {left} day{left === 1 ? '' : 's'} left.
          </span>{' '}
          <span className="text-slate-400">Every feature is on. After the trial, DevFlow needs a license.</span>
        </span>
      </p>
      <button
        type="button"
        onClick={() => void openPricing(state)}
        className={`press shrink-0 rounded-lg border px-3 py-1.5 text-xs font-semibold ${
          urgent
            ? 'border-amber-400/40 bg-amber-400/10 text-amber-200 hover:bg-amber-400/20'
            : 'border-slate-600 text-slate-200 hover:border-slate-400'
        }`}
      >
        See plans
      </button>
    </div>
  )
}
