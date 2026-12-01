import { useEffect, useState } from 'react'
import { Database, Eye, EyeOff, RefreshCw, UserPlus } from 'lucide-react'
import { api } from '../../lib/ipc'
import { notify } from '../../state/notifications'
import { errMsg, useData } from '../../state/data'
import { engineMeta } from '../../lib/data-format'
import type { DataSource, DbInfo, NewDbUser } from '../../shared/data'
import { Btn, Dialog, TypedConfirmDialog } from './ui'

const NAME_RE = /^[A-Za-z_][A-Za-z0-9_$]{0,62}$/
const NO_DBS: DbInfo[] = []

export function CreateDatabaseDialog({ src, open, onClose, onCreated }: { src: DataSource; open: boolean; onClose: () => void; onCreated?: (name: string) => void }) {
  const [name, setName] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  useEffect(() => {
    if (open) {
      setName('')
      setError(null)
    }
  }, [open])
  const valid = NAME_RE.test(name)
  const exists = useData((s) => s.dbs[src.id]?.data?.some((d) => d.name === name) ?? false)

  async function create() {
    if (!valid || exists || busy) return
    setBusy(true)
    setError(null)
    try {
      const res = await api.dataCreateDatabase(src.id, name)
      if (!res.ok) {
        setError(res.error ?? 'Could not create the database')
        return
      }
      notify('success', 'Database created', `${name} on ${src.name}`)
      await useData.getState().loadDatabases(src.id, true)
      onCreated?.(name)
      onClose()
    } catch (e) {
      setError(errMsg(e))
    } finally {
      setBusy(false)
    }
  }

  return (
    <Dialog
      open={open}
      onClose={onClose}
      busy={busy}
      width={440}
      icon={<Database size={17} className="text-accent" />}
      title="New database"
      description={
        <>
          On <span className="font-medium text-slate-200">{src.name}</span> ({engineMeta(src.engine).label})
        </>
      }
      footer={
        <>
          <Btn variant="secondary" onClick={onClose} disabled={busy}>
            Cancel
          </Btn>
          <Btn variant="primary" onClick={create} disabled={!valid || exists || busy} busy={busy}>
            Create database
          </Btn>
        </>
      }
    >
      <label className="block text-xs font-medium text-slate-400">
        Name
        <input
          value={name}
          onChange={(e) => setName(e.target.value.trim())}
          onKeyDown={(e) => e.key === 'Enter' && create()}
          placeholder="my_app_dev"
          spellCheck={false}
          className={`net-input mt-1.5 w-full font-mono ${name && (!valid || exists) ? '!border-rose-500/60' : ''}`}
        />
      </label>
      <p className={`mt-1.5 text-[11px] ${name && (!valid || exists) ? 'text-rose-400' : 'text-slate-500'}`}>
        {exists ? 'A database with this name already exists.' : name && !valid ? 'Start with a letter or underscore; letters, digits, _ and $ only (max 63).' : 'Letters, digits and underscores. Encoding follows the server default (UTF-8).'}
      </p>
      {error && <p className="mt-3 rounded-lg border border-rose-500/30 bg-rose-500/10 px-3 py-2 font-mono text-xs text-rose-300 select-text">{error}</p>}
    </Dialog>
  )
}

export function DropDatabaseDialog({ src, name, onClose, onDropped }: { src: DataSource; name: string | null; onClose: () => void; onDropped?: () => void }) {
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  useEffect(() => setError(null), [name])

  async function drop() {
    if (!name || busy) return
    setBusy(true)
    setError(null)
    try {
      const res = await api.dataDropDatabase(src.id, name)
      if (!res.ok) {
        setError(res.error ?? 'Could not drop the database')
        return
      }
      notify('success', 'Database dropped', `${name} on ${src.name}`)
      const st = useData.getState()
      // close tabs that pointed into the dropped database
      for (const t of st.tabs) {
        if (t.sourceId === src.id && 'database' in t && t.database === name) st.closeTab(t.id)
      }
      st.invalidate(src.id, name)
      await st.loadDatabases(src.id, true)
      onDropped?.()
      onClose()
    } catch (e) {
      setError(errMsg(e))
    } finally {
      setBusy(false)
    }
  }

  return (
    <TypedConfirmDialog
      open={name != null}
      onClose={onClose}
      onConfirm={drop}
      busy={busy}
      error={error}
      title={`Drop database “${name ?? ''}”?`}
      expected={name ?? ''}
      confirmLabel="Drop database"
      message={
        <>
          This permanently deletes <b className="text-slate-200">{name}</b> and every table, view and row in it on <b className="text-slate-200">{src.name}</b>. It cannot be undone — make a backup first if you
          might need the data.
        </>
      }
    />
  )
}

function generatePassword(len = 20): string {
  const chars = 'ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789-_'
  const buf = new Uint32Array(len)
  crypto.getRandomValues(buf)
  return Array.from(buf, (n) => chars[n % chars.length]).join('')
}

export function CreateUserDialog({ src, open, onClose, onCreated }: { src: DataSource; open: boolean; onClose: () => void; onCreated?: () => void }) {
  const dbsData = useData((s) => s.dbs[src.id]?.data)
  const dbs = dbsData ?? NO_DBS
  const [draft, setDraft] = useState<NewDbUser>({ name: '', password: '', database: null, access: 'readwrite' })
  const [show, setShow] = useState(false)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)

  useEffect(() => {
    if (!open) return
    setDraft({ name: '', password: generatePassword(), database: src.database ?? dbs.find((d) => !d.isSystem)?.name ?? null, access: 'readwrite' })
    setError(null)
    setShow(false)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open])

  const nameOk = /^[A-Za-z_][\w.-]{0,62}$/.test(draft.name)
  const pwOk = draft.password.length >= 8

  async function create() {
    if (!nameOk || !pwOk || busy) return
    setBusy(true)
    setError(null)
    try {
      const res = await api.dataCreateUser(src.id, draft)
      if (!res.ok) {
        setError(res.error ?? 'Could not create the user')
        return
      }
      notify('success', 'User created', `${draft.name} on ${src.name}`)
      onCreated?.()
      onClose()
    } catch (e) {
      setError(errMsg(e))
    } finally {
      setBusy(false)
    }
  }

  const ACCESS: { id: NewDbUser['access']; label: string; hint: string }[] = [
    { id: 'readonly', label: 'Read only', hint: 'SELECT' },
    { id: 'readwrite', label: 'Read & write', hint: 'SELECT, INSERT, UPDATE, DELETE' },
    { id: 'all', label: 'Full access', hint: 'ALL PRIVILEGES (incl. DDL)' },
  ]

  return (
    <Dialog
      open={open}
      onClose={onClose}
      busy={busy}
      width={500}
      icon={<UserPlus size={17} className="text-accent" />}
      title="New database user"
      description={<>Creates a login on {src.name} and grants it access to one database.</>}
      footer={
        <>
          <Btn variant="secondary" onClick={onClose} disabled={busy}>
            Cancel
          </Btn>
          <Btn variant="primary" onClick={create} disabled={!nameOk || !pwOk || busy} busy={busy}>
            Create user
          </Btn>
        </>
      }
    >
      <div className="grid gap-4">
        <label className="block text-xs font-medium text-slate-400">
          User name
          <input
            value={draft.name}
            onChange={(e) => setDraft({ ...draft, name: e.target.value.trim() })}
            placeholder="app_user"
            spellCheck={false}
            className={`net-input mt-1.5 w-full font-mono ${draft.name && !nameOk ? '!border-rose-500/60' : ''}`}
          />
        </label>
        <div>
          <label className="block text-xs font-medium text-slate-400" htmlFor="new-user-pw">
            Password
          </label>
          <div className="mt-1.5 flex gap-2">
            <div className="relative min-w-0 flex-1">
              <input
                id="new-user-pw"
                type={show ? 'text' : 'password'}
                value={draft.password}
                onChange={(e) => setDraft({ ...draft, password: e.target.value })}
                spellCheck={false}
                autoComplete="new-password"
                className={`net-input w-full !pr-9 font-mono ${!pwOk ? '!border-rose-500/60' : ''}`}
              />
              <button type="button" onClick={() => setShow((s) => !s)} className="absolute top-2.5 right-2.5 text-slate-500 hover:text-slate-300" aria-label={show ? 'Hide password' : 'Show password'}>
                {show ? <EyeOff size={15} /> : <Eye size={15} />}
              </button>
            </div>
            <Btn variant="secondary" icon={<RefreshCw size={13} />} onClick={() => setDraft({ ...draft, password: generatePassword() })} title="Generate a strong password">
              Generate
            </Btn>
          </div>
          {!pwOk && <p className="mt-1 text-[11px] text-rose-400">At least 8 characters.</p>}
        </div>
        <label className="block text-xs font-medium text-slate-400">
          Grant on database
          <select value={draft.database ?? ''} onChange={(e) => setDraft({ ...draft, database: e.target.value || null })} className="net-select mt-1.5 w-full">
            <option value="">No grant (login only)</option>
            {dbs
              .filter((d) => !d.isSystem)
              .map((d) => (
                <option key={d.name} value={d.name}>
                  {d.name}
                </option>
              ))}
          </select>
        </label>
        <fieldset disabled={!draft.database}>
          <legend className="mb-1.5 text-xs font-medium text-slate-400">Access</legend>
          <div className="grid grid-cols-3 gap-2">
            {ACCESS.map((a) => (
              <button
                key={a.id}
                type="button"
                onClick={() => setDraft({ ...draft, access: a.id })}
                className={`net-choice !items-start !gap-0 flex-col !p-2.5 ${draft.access === a.id ? 'net-choice-active' : ''}`}
                aria-pressed={draft.access === a.id}
              >
                <span className="text-xs font-semibold text-slate-200">{a.label}</span>
                <span className="mt-0.5 text-[10.5px] leading-snug text-slate-500">{a.hint}</span>
              </button>
            ))}
          </div>
        </fieldset>
        {error && <p className="rounded-lg border border-rose-500/30 bg-rose-500/10 px-3 py-2 font-mono text-xs text-rose-300 select-text">{error}</p>}
      </div>
    </Dialog>
  )
}
