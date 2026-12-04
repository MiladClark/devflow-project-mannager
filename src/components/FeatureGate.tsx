import { Crown, ExternalLink, Loader2 } from 'lucide-react'
import { openPricing, useEntitlements, type Entitlements } from '../lib/entitlements'

type Feature = 'dataExplorer' | 'containers' | 'remoteServers' | 'networkControl'

const COPY: Record<Feature, { name: string; line: string }> = {
  dataExplorer: {
    name: 'Data Explorer',
    line: 'Browse and edit Postgres, MySQL, SQLite, MongoDB and Redis, run SQL and export results.',
  },
  containers: {
    name: 'Containers',
    line: 'Run and inspect Docker containers, images, volumes, networks and compose stacks.',
  },
  remoteServers: {
    name: 'Servers',
    line: 'Keep your SSH hosts in one place, with tunnels, remote Docker and a terminal.',
  },
  networkControl: {
    name: 'Network control',
    line: 'See traffic per app, and block, limit or prioritise any of them with rules.',
  },
}

/**
 * Shows a Pro page only to plans that include it; other plans see what the
 * page does and a link to the plans. The backend refuses the page's calls
 * either way (see `gate_channel`).
 */
export function FeatureGate({ feature, children }: { feature: Feature; children: React.ReactNode }) {
  const ent = useEntitlements()
  if (!ent.loaded) {
    return (
      <div className="flex h-full items-center justify-center">
        <Loader2 className="animate-spin text-accent" size={24} />
      </div>
    )
  }
  if (ent[feature as keyof Entitlements]) return <>{children}</>
  const c = COPY[feature]
  return (
    <div className="flex h-full flex-col items-center justify-center gap-4 px-6 text-center">
      <span className="flex h-12 w-12 items-center justify-center rounded-2xl border border-amber-400/30 bg-amber-400/10 text-amber-300">
        <Crown size={22} />
      </span>
      <div>
        <h1 className="text-xl font-bold text-white">{c.name} is part of DevFlow Pro</h1>
        <p className="mx-auto mt-2 max-w-md text-sm leading-relaxed text-slate-400">{c.line}</p>
        <p className="mx-auto mt-1 max-w-md text-sm text-slate-500">
          Your plan ({ent.plan}) does not include it. Pro and Lifetime do.
        </p>
      </div>
      <button
        type="button"
        onClick={() => void openPricing()}
        className="press flex items-center gap-2 rounded-xl bg-accent px-5 py-2.5 text-sm font-semibold text-accent-fg hover:bg-cyan-300"
      >
        <ExternalLink size={16} />
        See plans
      </button>
    </div>
  )
}
