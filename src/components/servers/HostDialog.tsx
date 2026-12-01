import { useEffect, useMemo, useRef, useState } from 'react'
import { CheckCircle2, Eye, EyeOff, FolderOpen, KeyRound, Lock, Server, ShieldAlert, ShieldCheck, Zap, XCircle } from 'lucide-react'
import { api } from '../../lib/ipc'
import { notify } from '../../state/notifications'
import { errText, useRemote } from '../../state/remote'
import type { HostEnvironment, RemoteAuth, RemoteHost, RemoteHostInput, RemoteTestResult } from '../../shared/remote'
import { Switch } from '../Switch'
import { Segmented } from '../network/NetUi'
import { Btn, CopyButton, Dialog } from '../data/ui'
import { isAuthError } from './bits'

const label = 'block text-xs font-medium text-slate-400'

/**
 * Add / edit a server. The secret (password or key passphrase) is only sent
 * when it changed: untouched = keep the stored one, "Remove stored" = ''.
 * "Test connection" reports latency, OS, Docker and the host key; an unknown
 * key can be trusted (pinned) on save after the user ticks that they verified
 * it — a changed key never can be from here.
 */
export function HostDialog({ open, host, onClose, onSaved }: { open: boolean; host: RemoteHost | null; onClose: () => void; onSaved?: (h: RemoteHost) => void }) {
  const [name, setName] = useState('')
  const [address, setAddress] = useState('')
  const [port, setPort] = useState('22')
  const [user, setUser] = useState('')
  const [auth, setAuth] = useState<RemoteAuth>('key')
  const [keyPath, setKeyPath] = useState('')
  /** undefined = keep stored · '' = clear · text = replace */
  const [secret, setSecret] = useState<string | undefined>(undefined)
  const [showSecret, setShowSecret] = useState(false)
  const [env, setEnv] = useState<HostEnvironment>('development')
  const [readOnly, setReadOnly] = useState(false)
  const [roTouched, setRoTouched] = useState(false)
  const [tags, setTags] = useState('')
  const [testing, setTesting] = useState(false)
  const [test, setTest] = useState<RemoteTestResult | null>(null)
  const [trustIt, setTrustIt] = useState(false)
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState<string | null>(null)
  /** a new server saved from this dialog that stays open (its login failed right after trusting the key) */
  const [savedId, setSavedId] = useState<string | null>(null)
  /**
   * bumped whenever the connection details change or the dialog (re)opens: a
   * test still running for the OLD address must not land — its host key could
   * otherwise be pinned to the new one with "I compared this fingerprint".
   */
  const testSeq = useRef(0)

  useEffect(() => {
    if (!open) return
    setName(host?.name ?? '')
    setAddress(host?.host ?? '')
    setPort(String(host?.port ?? 22))
    setUser(host?.user ?? '')
    setAuth(host?.auth ?? 'key')
    setKeyPath(host?.keyPath ?? '')
    setSecret(undefined)
    setShowSecret(false)
    setEnv(host?.environment ?? 'development')
    setReadOnly(host?.readOnly ?? false)
    setRoTouched(!!host)
    setTags((host?.tags ?? []).join(', '))
    setTest(null)
    setTrustIt(false)
    setError(null)
    setSavedId(null)
    // by id: the store hands out a new host object on every reload (e.g. a connect finishing) — that must not wipe the form
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, host?.id])

  const portNum = Number(port)
  const input: RemoteHostInput = useMemo(
    () => ({
      id: host?.id ?? savedId,
      name: name.trim(),
      host: address.trim(),
      port: portNum,
      user: user.trim(),
      auth,
      keyPath: auth === 'key' ? keyPath.trim() || null : null,
      ...(secret !== undefined ? { secret } : {}),
      environment: env,
      readOnly,
      tags: tags
        .split(',')
        .map((t) => t.trim())
        .filter(Boolean),
    }),
    [host?.id, savedId, name, address, portNum, user, auth, keyPath, secret, env, readOnly, tags],
  )
  const problems = [
    !name.trim() && 'name',
    !address.trim() && 'host',
    !(Number.isInteger(portNum) && portNum > 0 && portNum < 65536) && 'port',
    !user.trim() && 'user',
    auth === 'key' && !keyPath.trim() && 'key file',
  ].filter(Boolean) as string[]

  // re-test whenever connection details change
  useEffect(() => {
    testSeq.current++
    setTest(null)
    setTrustIt(false)
    setTesting(false)
  }, [open, host?.id, address, port, user, auth, keyPath, secret])

  function setEnvironment(v: HostEnvironment) {
    setEnv(v)
    // production defaults to read-only unless the user chose otherwise
    if (!roTouched) setReadOnly(v === 'production')
  }

  async function runTest() {
    const n = ++testSeq.current
    setTesting(true)
    setError(null)
    try {
      const res = await api.remoteTest(input)
      if (n === testSeq.current) setTest(res)
    } catch (e) {
      if (n === testSeq.current) setTest({ ok: false, error: errText(e) })
    } finally {
      if (n === testSeq.current) setTesting(false)
    }
  }

  async function save() {
    if (problems.length) return
    setSaving(true)
    setError(null)
    try {
      const res = await api.remoteSaveHost(input)
      if (!res.ok || !res.host) {
        setError(res.error ?? 'Could not save the server')
        return
      }
      const saved = res.host
      setSavedId(saved.id)
      const updated = !!host || !!savedId
      let trusted = false
      if (trustIt && test?.hostKey && !test.hostKey.changed) {
        const t = await api.remoteTrustHostKey(saved.id, test.hostKey.fingerprint)
        if (!t.ok) notify('warn', 'Saved, but the host key was not trusted', t.error)
        else trusted = true
      }
      await useRemote.getState().load()
      const where = `${saved.name} · ${saved.user}@${saved.host}`
      // the login was not tested yet (a password is never sent to an untrusted key) — test it now,
      // so the user sees the real result instead of a "saved" that may not be able to log in
      if (trusted && test && !test.ok) {
        setTrustIt(false)
        const n = ++testSeq.current
        setTesting(true)
        let r: RemoteTestResult
        try {
          r = await api.remoteTest({ ...input, id: saved.id })
        } catch (e) {
          r = { ok: false, error: errText(e) }
        }
        if (n !== testSeq.current) return // the details were edited meanwhile
        setTesting(false)
        setTest(r)
        if (!r.ok) {
          // stay open on the saved server: the credentials can be fixed right here
          notify('warn', `${saved.name} saved — the login failed`, r.error)
          return
        }
        notify('success', updated ? 'Server updated · login OK' : 'Server added · login OK', `${where}${r.latencyMs != null ? ` · ${r.latencyMs} ms` : ''}`)
      } else notify('success', updated ? 'Server updated' : 'Server added', where)
      onSaved?.(saved)
      onClose()
    } catch (e) {
      setError(errText(e))
    } finally {
      setSaving(false)
    }
  }

  const hasStored = !!host?.hasSecret
  const secretLabel = auth === 'password' ? 'Password' : 'Key passphrase'
  const secretPlaceholder = secret === '' ? 'Will be removed on save' : hasStored ? '•••••••• stored — leave empty to keep' : auth === 'password' ? 'Password' : 'Only if the key is encrypted'
  const key = test?.hostKey
  /**
   * the server's key isn't trusted yet and, for a password, no credentials were sent: a step
   * (verify → trust → the login is tested), not a failure
   */
  const awaitingTrust = !!test && !test.ok && !!test.needsHostKeyTrust && !!key && !key.known && !key.changed
  const editingSaved = !!host || !!savedId

  return (
    <Dialog
      open={open}
      onClose={onClose}
      busy={saving}
      width={620}
      icon={<Server size={17} className="text-accent" />}
      title={host ? `Edit ${host.name}` : savedId ? `Edit ${name.trim() || 'server'}` : 'Add a server'}
      description="Everything goes over SSH — databases through port forwards, Docker through the forwarded socket."
      footer={
        <>
          <Btn variant="secondary" icon={testing ? undefined : <Zap size={14} />} busy={testing} onClick={() => void runTest()} disabled={testing || problems.length > 0}>
            Test connection
          </Btn>
          <span className="flex-1" />
          <Btn variant="secondary" onClick={onClose} disabled={saving}>
            Cancel
          </Btn>
          <Btn variant="primary" onClick={() => void save()} busy={saving} disabled={saving || problems.length > 0} title={problems.length ? `Missing: ${problems.join(', ')}` : undefined}>
            {editingSaved ? (trustIt ? 'Trust key & save' : 'Save changes') : trustIt ? 'Trust key & add server' : 'Add server'}
          </Btn>
        </>
      }
    >
      <div className="grid gap-4">
        <div className="grid grid-cols-[minmax(0,1fr)_minmax(0,1.4fr)] gap-3">
          <label className={label}>
            Name
            <input value={name} onChange={(e) => setName(e.target.value)} placeholder="Production VPS" className="net-input mt-1.5 w-full" data-autofocus />
          </label>
          <label className={label}>
            Tags <span className="font-normal text-slate-500">(comma separated)</span>
            <input value={tags} onChange={(e) => setTags(e.target.value)} placeholder="hetzner, acme" className="net-input mt-1.5 w-full" />
          </label>
        </div>
        <div className="grid grid-cols-[minmax(0,1fr)_6rem_minmax(0,0.8fr)] gap-3">
          <label className={label}>
            Host
            <input value={address} onChange={(e) => setAddress(e.target.value)} placeholder="203.0.113.10 or server.example.com" spellCheck={false} className="net-input mt-1.5 w-full font-mono" />
          </label>
          <label className={label}>
            Port
            <input value={port} onChange={(e) => setPort(e.target.value.replace(/\D/g, '').slice(0, 5))} className={`net-input mt-1.5 w-full font-mono ${problems.includes('port') ? '!border-rose-500/60' : ''}`} />
          </label>
          <label className={label}>
            User
            <input value={user} onChange={(e) => setUser(e.target.value)} placeholder="deploy" spellCheck={false} className="net-input mt-1.5 w-full font-mono" />
          </label>
        </div>

        <div>
          <p className={`${label} mb-1.5`}>Authentication</p>
          <Segmented
            value={auth}
            onChange={(v) => {
              setAuth(v)
              setSecret(undefined)
            }}
            ariaLabel="Authentication"
            options={[
              { id: 'key', label: <span className="flex items-center gap-1.5"><KeyRound size={13} />Private key</span> },
              { id: 'password', label: <span className="flex items-center gap-1.5"><Lock size={13} />Password</span> },
              { id: 'agent', label: 'SSH agent', title: 'Use keys loaded in the Windows OpenSSH agent / Pageant' },
            ]}
          />
          {auth === 'key' && (
            <div className="mt-2.5 flex gap-2">
              <input value={keyPath} onChange={(e) => setKeyPath(e.target.value)} placeholder="C:\Users\you\.ssh\id_ed25519" spellCheck={false} className="net-input min-w-0 flex-1 font-mono !text-xs" aria-label="Private key file" />
              <Btn
                variant="secondary"
                icon={<FolderOpen size={14} />}
                onClick={async () => {
                  const p = await api.remotePickKey().catch(() => null)
                  if (p) setKeyPath(p)
                }}
              >
                Browse
              </Btn>
            </div>
          )}
          {auth === 'agent' ? (
            <p className="mt-2 text-[11px] text-slate-500">No secret is stored — the running SSH agent signs the login.</p>
          ) : (
            <div className="mt-2.5">
              <div className="relative">
                <input
                  type={showSecret ? 'text' : 'password'}
                  value={secret ?? ''}
                  onChange={(e) => setSecret(e.target.value === '' && hasStored ? undefined : e.target.value)}
                  placeholder={secretPlaceholder}
                  autoComplete="new-password"
                  className="net-input w-full !pr-9"
                  aria-label={secretLabel}
                />
                <button type="button" onClick={() => setShowSecret((v) => !v)} className="absolute top-2.5 right-2.5 text-slate-500 hover:text-slate-300" aria-label={showSecret ? 'Hide' : 'Show'}>
                  {showSecret ? <EyeOff size={15} /> : <Eye size={15} />}
                </button>
              </div>
              <p className="mt-1 flex items-center justify-between text-[11px] text-slate-500">
                <span>{secretLabel} is stored encrypted for your Windows account.</span>
                {hasStored && (
                  <button type="button" onClick={() => setSecret(secret === '' ? undefined : '')} className={secret === '' ? 'text-amber-400' : 'hover:text-rose-400'}>
                    {secret === '' ? 'Keep stored' : 'Remove stored'}
                  </button>
                )}
              </p>
            </div>
          )}
        </div>

        <div className="grid gap-3 rounded-xl border border-edge bg-panel2/40 p-3.5 sm:grid-cols-[auto_minmax(0,1fr)] sm:items-center">
          <div>
            <p className={`${label} mb-1.5`}>Environment</p>
            <Segmented
              value={env}
              onChange={setEnvironment}
              size="sm"
              ariaLabel="Environment"
              options={[
                { id: 'production', label: 'Production' },
                { id: 'staging', label: 'Staging' },
                { id: 'development', label: 'Development' },
              ]}
            />
          </div>
          <label className="flex items-start gap-3 text-xs text-slate-300 sm:justify-self-end">
            <Switch
              size="sm"
              checked={readOnly}
              onChange={(v) => {
                setReadOnly(v)
                setRoTouched(true)
              }}
              ariaLabel="Read-only"
            />
            <span>
              Read-only
              <span className="block max-w-[17rem] text-slate-500">Refuse writes: DB edits, container actions and service control.{env === 'production' ? ' Recommended for production.' : ''}</span>
            </span>
          </label>
        </div>

        {test && !awaitingTrust && (
          <div className={`rounded-xl border px-3.5 py-3 text-xs ${test.ok ? 'border-emerald-500/30 bg-emerald-500/5' : 'border-rose-500/30 bg-rose-500/5'}`} role="status">
            <p className={`flex items-center gap-2 font-medium ${test.ok ? 'text-emerald-400' : 'text-rose-400'}`}>
              {test.ok ? <CheckCircle2 size={14} /> : <XCircle size={14} />}
              {test.ok ? `Reachable${test.latencyMs != null ? ` · ${test.latencyMs} ms` : ''}` : 'Test failed'}
            </p>
            {test.error && <p className="mt-1 font-mono break-words text-slate-400 select-text">{test.error}</p>}
            {!test.ok && isAuthError(test.error) && (
              <p className="mt-1.5 text-slate-300">
                Check the user and {auth === 'password' ? 'password' : auth === 'key' ? 'key file / passphrase' : 'keys loaded in the SSH agent'} above, then {editingSaved ? 'save' : 'test'} again.
              </p>
            )}
            {test.ok && (test.os || test.dockerAvailable != null) && (
              <p className="mt-1 text-slate-400">
                {test.os}
                {test.dockerAvailable != null && <> · Docker {test.dockerAvailable ? 'available' : 'not found'}</>}
              </p>
            )}
          </div>
        )}

        {key && (
          <div
            className={`rounded-xl border px-3.5 py-3 text-xs ${key.changed ? 'border-rose-500/40 bg-rose-500/8' : key.known ? 'border-emerald-500/25 bg-emerald-500/5' : awaitingTrust ? 'border-accent/35 bg-accent/6' : 'border-amber-500/35 bg-amber-500/5'}`}
            role={awaitingTrust ? 'status' : undefined}
          >
            <p className={`flex items-center gap-2 font-semibold ${key.changed ? 'text-rose-400' : key.known ? 'text-emerald-400' : awaitingTrust ? 'text-accent' : 'text-amber-400'}`}>
              {key.changed ? <ShieldAlert size={14} /> : awaitingTrust ? <KeyRound size={14} /> : <ShieldCheck size={14} />}
              {key.changed
                ? 'Host key CHANGED — possible man-in-the-middle'
                : key.known
                  ? 'Host key matches the trusted key'
                  : awaitingTrust
                    ? 'Verify this server’s fingerprint first'
                    : 'New host key — verify before trusting'}
            </p>
            {awaitingTrust && (
              <p className="mt-1 leading-relaxed text-slate-300">
                {auth === 'password' ? 'The password is only sent after you trust it' : 'DevFlow logs in only after you trust it'} — tick the box below and{' '}
                {editingSaved ? 'save' : 'add the server'}; the login is tested right after.
              </p>
            )}
            <p className="mt-1.5 flex items-center gap-1 font-mono text-[12px] break-all text-slate-200 select-text">
              <span className="text-slate-500">{key.algorithm}</span> {key.fingerprint}
              <CopyButton text={key.fingerprint} label="Copy fingerprint" size={12} />
            </p>
            {key.changed ? (
              <p className="mt-1.5 leading-relaxed text-slate-400">
                Don’t trust it from here. Close this dialog and use <b className="text-slate-300">Connect</b> on the server to review the old and new fingerprints.
              </p>
            ) : !key.known ? (
              <label className="mt-2 flex items-start gap-2 text-slate-300">
                <input type="checkbox" checked={trustIt} onChange={(e) => setTrustIt(e.target.checked)} className="mt-0.5 accent-[var(--color-accent)]" />
                <span>
                  I compared this fingerprint with the server (<code className="font-mono text-[11px]">ssh-keygen -lf /etc/ssh/ssh_host_*_key.pub</code>) and trust it
                </span>
              </label>
            ) : null}
          </div>
        )}

        {error && <p className="rounded-lg border border-rose-500/30 bg-rose-500/10 px-3 py-2 font-mono text-xs text-rose-300 select-text">{error}</p>}
      </div>
    </Dialog>
  )
}
