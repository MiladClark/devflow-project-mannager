import { Crown } from 'lucide-react'
import { openPricing } from '../lib/entitlements'

/** Inline note that a feature needs a bigger plan, with a link to the plans. */
export function UpgradePrompt({ message }: { message: string }) {
  return (
    <div className="flex items-center gap-3 rounded-xl border border-amber-500/30 bg-amber-500/5 px-4 py-3 text-sm text-slate-300">
      <Crown size={16} className="shrink-0 text-amber-300" />
      <p className="flex-1">{message}</p>
      <button
        type="button"
        onClick={() => void openPricing()}
        className="shrink-0 rounded-lg border border-amber-400/40 bg-amber-400/10 px-3 py-1.5 text-xs font-semibold text-amber-300 hover:bg-amber-400/20"
      >
        See plans
      </button>
    </div>
  )
}
