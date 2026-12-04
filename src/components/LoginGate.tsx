import { useEffect, useState } from 'react'
import { ExternalLink, Loader2, LogIn, Lock } from 'lucide-react'
import { api, isElectron } from '../lib/ipc'
import { openPricing } from '../lib/entitlements'
import { notify } from '../state/notifications'
import logoBlue from '../assets/logo-blue.svg'
import { FramelessChrome } from './FramelessChrome'
import type { LicenseState } from '../shared/types'

/**
 * DevFlow opens straight away: the first 15 days are a free trial with every
 * feature and no account. When the trial ends without a license, this screen
 * takes over the window until the person signs in with a license.
 */
export function LoginGate({ children }: { children: React.ReactNode }) {
  const [state, setState] = useState<LicenseState | null>(null)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')

  useEffect(() => {
    let cancelled = false
    api.getLicenseState().then((s) => !cancelled && setState(s))
    const off = api.onLicenseChanged((s) => !cancelled && setState(s as LicenseState))
    return () => {
      cancelled = true
      off()
    }
  }, [])

  async function signIn() {
    if (!isElectron) {
      setError('Sign in is only available in the DevFlow desktop app.')
      return
    }
    setBusy(true)
    setError('')
    const res = await api.startAuth()
    setBusy(false)
    if (res.state) setState(res.state)
    if (res.ok && res.state && !res.state.locked) {
      notify('success', 'License active', res.state.userName ?? res.state.email)
    } else if (!res.ok) {
      setError(res.error ?? 'Sign in failed')
    }
  }

  if (state === null) {
    return (
      <FramelessChrome>
        <div className="app-screen flex h-full items-center justify-center bg-bg">
          <Loader2 className="animate-spin text-accent" size={32} />
        </div>
      </FramelessChrome>
    )
  }

  if (!state.locked) return <>{children}</>

  const signedInAs = state.signedIn ? state.userName || state.email : null
  return (
    <FramelessChrome>
      <div className="app-screen flex h-full flex-col items-center justify-center gap-6 bg-bg px-6 text-center">
        <div className="relative">
          <img src={logoBlue} alt="DevFlow" className="h-16 w-16" draggable={false} />
          <span className="absolute -bottom-1 -right-1 flex h-7 w-7 items-center justify-center rounded-full border-2 border-bg bg-amber-400 text-slate-900">
            <Lock size={14} />
          </span>
        </div>
        <div>
          <h1 className="text-2xl font-bold text-white">Your free trial has ended</h1>
          <p className="mx-auto mt-2 max-w-md text-sm leading-relaxed text-slate-400">
            You used DevFlow with every feature for 15 days. To keep going, get a license, then sign in with the
            same DevTune account. Your projects and settings are still here.
          </p>
        </div>

        {signedInAs && (
          <p className="rounded-lg border border-slate-700/60 bg-slate-800/40 px-3 py-1.5 text-xs text-slate-300">
            Signed in as <span className="font-medium text-white">{signedInAs}</span> · no license on this account yet
          </p>
        )}
        {error && <p className="max-w-md text-sm text-rose-400">{error}</p>}

        <div className="flex flex-wrap items-center justify-center gap-3">
          <button
            type="button"
            onClick={() => void openPricing(state)}
            className="press flex items-center gap-2 rounded-xl bg-accent px-6 py-3 text-base font-semibold text-accent-fg hover:bg-cyan-300"
          >
            <ExternalLink size={18} />
            Get a license
          </button>
          <button
            type="button"
            onClick={signIn}
            disabled={busy}
            className="press flex items-center gap-2 rounded-xl border border-slate-600 px-6 py-3 text-base font-semibold text-slate-200 hover:border-slate-400 disabled:opacity-50"
          >
            {busy ? <Loader2 size={18} className="animate-spin" /> : <LogIn size={18} />}
            {signedInAs ? 'I have a license — sign in again' : 'Sign in with DevTune'}
          </button>
        </div>
        <p className="max-w-sm text-xs leading-relaxed text-slate-500">
          Signing in opens your browser so you can approve this computer.
        </p>
      </div>
    </FramelessChrome>
  )
}
