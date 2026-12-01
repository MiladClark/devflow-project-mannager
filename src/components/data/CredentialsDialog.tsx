import { useEffect, useState } from 'react'
import { Eye, EyeOff, KeyRound } from 'lucide-react'
import { useData } from '../../state/data'
import { engineMeta } from '../../lib/data-format'
import { Btn, Dialog } from './ui'
import { EngineLogo } from './EngineLogo'

/**
 * Asks for credentials when a source answers `needsCredentials`. Retries the
 * connection in place, keeps the dialog open on a wrong password, and can
 * remember the credentials (DPAPI-encrypted by the backend).
 */
export function CredentialsDialog() {
  const prompt = useData((s) => s.credPrompt)
  const src = useData((s) => (prompt ? s.sources.find((x) => x.id === prompt.sourceId) : undefined))
  const [user, setUser] = useState('')
  const [password, setPassword] = useState('')
  const [database, setDatabase] = useState('')
  const [remember, setRemember] = useState(true)
  const [show, setShow] = useState(false)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)

  useEffect(() => {
    if (!prompt) {
      // don't keep a typed password in memory once the dialog is gone
      setPassword('')
      setShow(false)
      return
    }
    setUser(src?.user ?? '')
    setPassword('')
    setDatabase(src?.database ?? '')
    setRemember(true)
    setShow(false)
    setError(prompt.error ?? null)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [prompt?.sourceId])

  if (!prompt) return null

  async function submit() {
    if (!prompt || busy) return
    setBusy(true)
    setError(null)
    const st = useData.getState()
    const ok = await st.connect(prompt.sourceId, { interactive: false, creds: { user: user || null, password, database: database || null, remember } })
    setBusy(false)
    if (ok) {
      st.answerCredentials(true)
      return
    }
    const c = useData.getState().conn[prompt.sourceId]
    setError(c?.error ?? 'Could not connect')
  }

  const meta = src ? engineMeta(src.engine) : null

  return (
    <Dialog
      open
      onClose={() => useData.getState().answerCredentials(false)}
      busy={busy}
      width={440}
      icon={src ? <EngineLogo engine={src.engine} size={30} /> : <KeyRound size={17} className="text-accent" />}
      title={`Sign in to ${src?.name ?? 'database'}`}
      description={
        <>
          {meta?.label}
          {src?.host ? ` · ${src.host}${src.port ? `:${src.port}` : ''}` : ''} needs a user name and password.
        </>
      }
      footer={
        <>
          <Btn variant="secondary" onClick={() => useData.getState().answerCredentials(false)} disabled={busy}>
            Cancel
          </Btn>
          <Btn variant="primary" onClick={submit} busy={busy} disabled={busy || !password}>
            Connect
          </Btn>
        </>
      }
    >
      <form
        className="grid gap-3.5"
        onSubmit={(e) => {
          e.preventDefault()
          void submit()
        }}
      >
        <div className="grid grid-cols-2 gap-3">
          <label className="block text-xs font-medium text-slate-400">
            User
            <input value={user} onChange={(e) => setUser(e.target.value)} autoComplete="username" spellCheck={false} className="net-input mt-1.5 w-full" />
          </label>
          <label className="block text-xs font-medium text-slate-400">
            Database <span className="font-normal text-slate-500">(optional)</span>
            <input value={database} onChange={(e) => setDatabase(e.target.value)} spellCheck={false} className="net-input mt-1.5 w-full" />
          </label>
        </div>
        <div>
          <label htmlFor="cred-pw" className="block text-xs font-medium text-slate-400">
            Password
          </label>
          <div className="relative mt-1.5">
            <input
              id="cred-pw"
              data-autofocus
              type={show ? 'text' : 'password'}
              value={password}
              onChange={(e) => setPassword(e.target.value)}
              autoComplete="current-password"
              className={`net-input w-full !pr-9 ${error ? '!border-rose-500/60' : ''}`}
            />
            <button type="button" onClick={() => setShow((s) => !s)} className="absolute top-2.5 right-2.5 text-slate-500 hover:text-slate-300" aria-label={show ? 'Hide password' : 'Show password'}>
              {show ? <EyeOff size={15} /> : <Eye size={15} />}
            </button>
          </div>
        </div>
        <label className="flex items-start gap-2.5 text-xs text-slate-300">
          <input type="checkbox" checked={remember} onChange={(e) => setRemember(e.target.checked)} className="mt-0.5 accent-[var(--color-accent)]" />
          <span>
            Remember for this source
            <span className="block text-slate-500">Stored encrypted for your Windows account. Remove it any time with “Forget saved credentials”.</span>
          </span>
        </label>
        {error && <p className="rounded-lg border border-rose-500/30 bg-rose-500/10 px-3 py-2 font-mono text-xs text-rose-300 select-text">{error}</p>}
        <button type="submit" hidden />
      </form>
    </Dialog>
  )
}
