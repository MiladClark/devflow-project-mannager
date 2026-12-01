import { Loader2, Lock } from 'lucide-react'
import type { HostConnState, HostEnvironment, RemoteHost } from '../../shared/remote'

export const ENV_LABEL: Record<HostEnvironment, string> = { production: 'Production', staging: 'Staging', development: 'Development' }

/** Environment badge — production is red and carries a lock when read-only. */
export function EnvBadge({ env, readOnly, size = 'md' }: { env: HostEnvironment; readOnly?: boolean; size?: 'sm' | 'md' }) {
  const tone =
    env === 'production'
      ? 'border-rose-500/35 bg-rose-500/12 text-rose-400'
      : env === 'staging'
        ? 'border-amber-500/35 bg-amber-500/10 text-amber-400'
        : 'border-sky-500/30 bg-sky-500/10 text-sky-400'
  return (
    <span
      className={`inline-flex shrink-0 items-center gap-1 rounded-md border font-bold tracking-wide uppercase ${tone} ${size === 'sm' ? 'px-1 py-px text-[9px]' : 'px-1.5 py-0.5 text-[10px]'}`}
      title={`${ENV_LABEL[env]}${readOnly ? ' · read-only: writes are refused' : ''}`}
    >
      {readOnly && <Lock size={size === 'sm' ? 8 : 9} strokeWidth={2.5} />}
      {size === 'sm' ? (env === 'production' ? 'prod' : env === 'staging' ? 'stage' : 'dev') : ENV_LABEL[env]}
    </span>
  )
}

export function stateTone(state: HostConnState | undefined): string {
  return state === 'connected' ? 'bg-emerald-400' : state === 'connecting' ? 'bg-amber-400' : state === 'error' ? 'bg-rose-400' : 'bg-slate-500/60'
}

export function StateDot({ state, className = '' }: { state: HostConnState | undefined; className?: string }) {
  if (state === 'connecting') return <Loader2 size={10} className={`shrink-0 animate-spin text-amber-400 ${className}`} aria-label="Connecting" />
  return <span className={`inline-block h-2 w-2 shrink-0 rounded-full ${stateTone(state)} ${state === 'connected' ? 'shadow-[0_0_0_3px_color-mix(in_srgb,var(--color-emerald-400)_18%,transparent)]' : ''} ${className}`} aria-label={state ?? 'disconnected'} />
}

export function stateLabel(state: HostConnState | undefined, latency?: number | null): string {
  if (state === 'connected') return latency != null ? `Connected · ${latency} ms` : 'Connected'
  if (state === 'connecting') return 'Connecting…'
  if (state === 'error') return 'Connection failed'
  return 'Disconnected'
}

export function hostAddress(h: Pick<RemoteHost, 'user' | 'host' | 'port'>): string {
  return `${h.user}@${h.host}${h.port !== 22 ? `:${h.port}` : ''}`
}

/** Short fingerprint for compact UIs: "SHA256:q3Vt…TaKvE" */
export function shortFingerprint(fp: string | null | undefined): string {
  if (!fp) return '—'
  const [algo, rest] = fp.includes(':') ? fp.split(/:(.*)/s) : ['', fp]
  return rest && rest.length > 14 ? `${algo}:${rest.slice(0, 6)}…${rest.slice(-6)}` : fp
}

/**
 * An SSH authentication failure (wrong user / password / key / passphrase, or the backend gave up
 * after repeated failures) — fixable in the server settings, so the UI offers "Edit credentials".
 * Host-key problems are a different flow (verify / replace the key) and never match.
 */
export function isAuthError(err: string | null | undefined): boolean {
  if (!err || /host key/i.test(err)) return false
  // wording matches crates/remote/src/ssh.rs (e.g. "Permission denied — wrong password for …",
  // "No password is stored for this host.", "The server does not accept password logins for …")
  return /permission denied|authentication failed|auth(entication)? fail|too many authentication|no (password|passphrase) (is )?stored|bad (password|passphrase)|wrong (password|passphrase)|does not accept password logins|did not accept the key/i.test(err)
}
