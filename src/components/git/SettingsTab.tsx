/**
 * Repository settings: commit identity (repo or global), remotes (add, edit
 * fetch / push URL, rename, remove), behaviour switches backed by git config
 * (pull strategy, prune, auto-setup-remote, line endings, signing…), the
 * .gitignore editor and the GitHub CLI account.
 */
import { useEffect, useMemo, useState, type ReactNode } from 'react'
import { Check, Cloud, FileText, Globe, KeyRound, Pencil, Plus, RefreshCw, Save, Settings2, Trash2, UserRound, X } from 'lucide-react'
import { Btn, IconBtn, copyText } from '../data/ui'
import { confirmAction } from '../../state/confirm'
import { api } from '../../lib/ipc'
import type { GitRemote } from '../../shared/git'
import { Avatar, EmptyState, Field, GitHubMark, LoadingRows, useGitRead } from './bits'
import { useGit } from './context'

function Card({ title, icon, description, children, actions }: { title: string; icon: ReactNode; description?: ReactNode; children: ReactNode; actions?: ReactNode }) {
  return (
    <section className="rounded-2xl border border-edge bg-panel">
      <header className="flex items-start gap-3 border-b border-edge px-5 py-3.5">
        <span className="mt-0.5 text-accent">{icon}</span>
        <div className="min-w-0 flex-1">
          <h3 className="text-[13.5px] font-semibold text-white">{title}</h3>
          {description && <p className="mt-0.5 text-[12px] text-slate-500">{description}</p>}
        </div>
        {actions}
      </header>
      <div className="px-5 py-4">{children}</div>
    </section>
  )
}

// ------------------------------------------------------------------ identity

function Identity({ local, global }: { local: Record<string, string>; global: Record<string, string> }) {
  const { run } = useGit()
  const [scope, setScope] = useState<'local' | 'global'>(local['user.name'] || local['user.email'] ? 'local' : 'global')
  const src = scope === 'local' ? local : global
  const [name, setName] = useState(src['user.name'] ?? '')
  const [email, setEmail] = useState(src['user.email'] ?? '')
  const [busy, setBusy] = useState(false)
  useEffect(() => {
    setName(src['user.name'] ?? '')
    setEmail(src['user.email'] ?? '')
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [scope, local, global])
  const effName = local['user.name'] ?? global['user.name']
  const effEmail = local['user.email'] ?? global['user.email']
  const dirty = name !== (src['user.name'] ?? '') || email !== (src['user.email'] ?? '')
  const emailBad = !!email && !/^[^\s@]+@[^\s@]+$/.test(email)
  const save = async () => {
    setBusy(true)
    const g = scope === 'global'
    if (name !== (src['user.name'] ?? '')) await run({ type: 'setConfig', key: 'user.name', value: name.trim() || null, global: g }, { success: false })
    if (email !== (src['user.email'] ?? '')) await run({ type: 'setConfig', key: 'user.email', value: email.trim() || null, global: g }, { success: 'Identity saved' })
    setBusy(false)
  }
  return (
    <Card title="Commit identity" icon={<UserRound size={16} />} description="The name and email recorded on every commit you make.">
      <div className="mb-4 flex items-center gap-3 rounded-xl border border-edge bg-bg/40 px-3.5 py-2.5">
        <Avatar name={effName ?? '?'} size={32} />
        <div className="min-w-0 flex-1 text-[12.5px]">
          <p className="truncate font-medium text-white">{effName ?? <span className="text-amber-300">No name set</span>}</p>
          <p className="truncate text-slate-500">{effEmail ?? <span className="text-amber-300">No email set — commits will fail</span>}</p>
        </div>
        <span className="text-[11px] text-slate-500">{local['user.name'] || local['user.email'] ? 'this repository overrides global' : 'from your global git config'}</span>
      </div>
      <div className="mb-3 flex gap-1.5">
        {(['local', 'global'] as const).map((s) => (
          <button key={s} type="button" onClick={() => setScope(s)} className={`rounded-lg border px-3 py-1.5 text-[12px] ${scope === s ? 'border-accent/50 bg-accent/10 text-accent' : 'border-edge text-slate-400 hover:text-slate-200'}`}>
            {s === 'local' ? 'This repository only' : 'Global (all repositories)'}
          </button>
        ))}
      </div>
      <div className="grid gap-3 sm:grid-cols-2">
        <Field label="Name">
          <input value={name} onChange={(e) => setName(e.target.value)} className="net-input" placeholder={scope === 'local' ? (global['user.name'] ?? 'Your Name') : 'Your Name'} />
        </Field>
        <Field label="Email" hint={emailBad ? <span className="text-rose-400">That doesn’t look like an email address.</span> : 'Use your GitHub no-reply address to keep your email private.'}>
          <input value={email} onChange={(e) => setEmail(e.target.value)} className="net-input" placeholder={scope === 'local' ? (global['user.email'] ?? 'you@example.com') : 'you@example.com'} />
        </Field>
      </div>
      <div className="mt-3 flex justify-end">
        <Btn size="sm" variant="primary" icon={<Save size={13} />} disabled={!dirty || emailBad} busy={busy} onClick={save}>
          Save identity
        </Btn>
      </div>
    </Card>
  )
}

// ------------------------------------------------------------------ remotes

function RemoteRow({ r }: { r: GitRemote }) {
  const { run, busy } = useGit()
  const [edit, setEdit] = useState(false)
  const [name, setName] = useState(r.name)
  const [fetchUrl, setFetchUrl] = useState(r.fetchUrl)
  const [pushUrl, setPushUrl] = useState(r.pushUrl)
  useEffect(() => {
    setName(r.name)
    setFetchUrl(r.fetchUrl)
    setPushUrl(r.pushUrl)
  }, [r])
  const save = async () => {
    let cur = r.name
    if (name.trim() && name.trim() !== r.name) {
      const res = await run({ type: 'renameRemote', from: r.name, to: name.trim() })
      if (!res.ok) return
      cur = name.trim()
    }
    if (fetchUrl.trim() !== r.fetchUrl) {
      const res = await run({ type: 'setRemoteUrl', name: cur, url: fetchUrl.trim() })
      if (!res.ok) return
    }
    if (pushUrl.trim() && pushUrl.trim() !== r.pushUrl && pushUrl.trim() !== fetchUrl.trim()) await run({ type: 'setRemoteUrl', name: cur, url: pushUrl.trim(), push: true })
    setEdit(false)
  }
  if (edit)
    return (
      <div className="flex flex-col gap-2.5 rounded-xl border border-accent/40 bg-accent/[0.04] p-3.5">
        <div className="grid gap-2.5 sm:grid-cols-[160px_1fr]">
          <Field label="Name">
            <input value={name} onChange={(e) => setName(e.target.value.replace(/\s+/g, '-'))} className="net-input font-mono" />
          </Field>
          <Field label="Fetch URL">
            <input value={fetchUrl} onChange={(e) => setFetchUrl(e.target.value)} className="net-input font-mono !text-[12.5px]" />
          </Field>
        </div>
        <Field label="Push URL" hint="Leave as is to push to the fetch URL.">
          <input value={pushUrl} onChange={(e) => setPushUrl(e.target.value)} className="net-input font-mono !text-[12.5px]" />
        </Field>
        <div className="flex justify-end gap-2">
          <Btn size="sm" variant="secondary" onClick={() => setEdit(false)}>
            Cancel
          </Btn>
          <Btn size="sm" variant="primary" icon={<Check size={13} />} disabled={!!busy || !name.trim() || !fetchUrl.trim()} onClick={save}>
            Save
          </Btn>
        </div>
      </div>
    )
  return (
    <div className="group flex items-center gap-3 rounded-xl border border-edge px-3.5 py-2.5">
      {r.github ? <GitHubMark size={16} className="shrink-0 text-slate-300" /> : <Cloud size={16} className="shrink-0 text-slate-500" />}
      <div className="min-w-0 flex-1">
        <p className="flex items-center gap-2 text-[13px]">
          <span className="font-mono font-semibold text-white">{r.name}</span>
          {r.github && (
            <span className="text-[11.5px] text-slate-500">
              {r.github.owner}/{r.github.name}
              {r.github.host !== 'github.com' ? ` on ${r.github.host}` : ''}
            </span>
          )}
        </p>
        <p className="truncate font-mono text-[11.5px] text-slate-500 select-text" title={r.fetchUrl}>
          {r.fetchUrl}
        </p>
        {r.pushUrl && r.pushUrl !== r.fetchUrl && (
          <p className="truncate font-mono text-[11.5px] text-slate-500 select-text">
            <span className="text-slate-600">push </span>
            {r.pushUrl}
          </p>
        )}
      </div>
      <span className="flex items-center gap-0.5 opacity-60 group-hover:opacity-100">
        <IconBtn label="Copy URL" size="sm" onClick={() => copyText(r.fetchUrl, 'URL copied')}>
          <Globe size={13} />
        </IconBtn>
        <IconBtn label="Fetch from this remote" size="sm" disabled={!!busy} onClick={() => run({ type: 'fetch', remote: r.name, prune: true })}>
          <RefreshCw size={13} />
        </IconBtn>
        <IconBtn label="Edit" size="sm" onClick={() => setEdit(true)}>
          <Pencil size={13} />
        </IconBtn>
        <IconBtn
          label="Remove"
          size="sm"
          tone="danger"
          disabled={!!busy}
          onClick={async () => {
            const ok = await confirmAction({ title: `Remove remote ${r.name}?`, message: `Only the link is removed from this repository (and its remote-tracking branches). Nothing on ${r.github ? 'GitHub' : 'the server'} is deleted.`, confirmLabel: 'Remove remote', variant: 'danger' })
            if (ok) await run({ type: 'removeRemote', name: r.name })
          }}
        >
          <Trash2 size={13} />
        </IconBtn>
      </span>
    </div>
  )
}

function Remotes() {
  const { remotes, run, busy } = useGit()
  const [adding, setAdding] = useState(false)
  const [name, setName] = useState('')
  const [url, setUrl] = useState('')
  useEffect(() => {
    if (adding) {
      setName(remotes?.some((r) => r.name === 'origin') ? 'upstream' : 'origin')
      setUrl('')
    }
  }, [adding, remotes])
  const urlOk = /^(https?:\/\/|git@|ssh:\/\/|git:\/\/|file:\/\/|[a-zA-Z]:\\|\/)/.test(url.trim())
  const add = async () => {
    const r = await run({ type: 'addRemote', name: name.trim(), url: url.trim() })
    if (r.ok) setAdding(false)
  }
  return (
    <Card
      title="Remotes"
      icon={<Cloud size={16} />}
      description="Where fetch, pull and push talk to. A GitHub remote turns on pull requests, Actions and issues."
      actions={
        !adding && (
          <Btn size="sm" variant="secondary" icon={<Plus size={13} />} onClick={() => setAdding(true)}>
            Add remote
          </Btn>
        )
      }
    >
      <div className="flex flex-col gap-2">
        {remotes === null ? <LoadingRows rows={2} /> : remotes.map((r) => <RemoteRow key={r.name} r={r} />)}
        {remotes && !remotes.length && !adding && (
          <EmptyState icon={<Cloud size={20} />} title="No remotes yet" action={<Btn size="sm" variant="primary" icon={<Plus size={13} />} onClick={() => setAdding(true)}>Add a remote</Btn>}>
            Create an empty repository on GitHub, then paste its URL here to publish this project.
          </EmptyState>
        )}
        {adding && (
          <div className="flex flex-col gap-2.5 rounded-xl border border-accent/40 bg-accent/[0.04] p-3.5">
            <div className="grid gap-2.5 sm:grid-cols-[160px_1fr]">
              <Field label="Name">
                <input value={name} onChange={(e) => setName(e.target.value.replace(/\s+/g, '-'))} className="net-input font-mono" />
              </Field>
              <Field label="URL" hint={url && !urlOk ? <span className="text-rose-400">Use https://…, git@host:owner/repo.git or ssh://…</span> : 'e.g. https://github.com/you/repo.git'}>
                <input autoFocus value={url} onChange={(e) => setUrl(e.target.value)} onKeyDown={(e) => e.key === 'Enter' && urlOk && name.trim() && add()} className="net-input font-mono !text-[12.5px]" placeholder="https://github.com/you/repo.git" />
              </Field>
            </div>
            <div className="flex justify-end gap-2">
              <Btn size="sm" variant="secondary" icon={<X size={13} />} onClick={() => setAdding(false)}>
                Cancel
              </Btn>
              <Btn size="sm" variant="primary" icon={<Plus size={13} />} disabled={!!busy || !urlOk || !name.trim()} onClick={add}>
                Add remote
              </Btn>
            </div>
          </div>
        )}
      </div>
    </Card>
  )
}

// ------------------------------------------------------------------ behaviour

interface SettingDef {
  key: string
  label: string
  hint: string
  options: Array<{ value: string; label: string }>
  globalOnly?: boolean
}

const BOOL = [
  { value: 'true', label: 'On' },
  { value: 'false', label: 'Off' },
]

const SETTINGS: SettingDef[] = [
  { key: 'pull.rebase', label: 'Pull strategy', hint: 'What Pull does when your branch and the remote have both moved.', options: [{ value: 'false', label: 'Merge' }, { value: 'true', label: 'Rebase' }, { value: 'merges', label: 'Rebase, keep merges' }] },
  { key: 'pull.ff', label: 'Pull fast-forward', hint: '“only” refuses to pull when histories diverged.', options: [{ value: 'true', label: 'Allowed' }, { value: 'only', label: 'Only' }, { value: 'false', label: 'Never' }] },
  { key: 'fetch.prune', label: 'Prune on fetch', hint: 'Remove remote-tracking branches that were deleted on the remote.', options: BOOL },
  { key: 'push.autosetupremote', label: 'Auto-publish new branches', hint: 'The first push of a branch sets its upstream automatically.', options: BOOL },
  { key: 'push.followtags', label: 'Push annotated tags', hint: 'Push sends annotated tags that point at pushed commits.', options: BOOL },
  { key: 'rebase.autostash', label: 'Auto-stash on rebase', hint: 'Stash local changes before a rebase and restore them after.', options: BOOL },
  { key: 'core.autocrlf', label: 'Line endings', hint: 'Windows usually wants “true” (CRLF on disk, LF in the repository).', options: [{ value: 'true', label: 'true (CRLF ↔ LF)' }, { value: 'input', label: 'input (LF in repo)' }, { value: 'false', label: 'false (as-is)' }] },
  { key: 'commit.gpgsign', label: 'Sign commits', hint: 'Requires a configured GPG / SSH signing key.', options: BOOL },
  { key: 'init.defaultbranch', label: 'Default branch for new repositories', hint: 'Used by git init. Global setting.', options: [{ value: 'main', label: 'main' }, { value: 'master', label: 'master' }, { value: 'develop', label: 'develop' }], globalOnly: true },
]

function Behaviour({ local, global }: { local: Record<string, string>; global: Record<string, string> }) {
  const { run, busy } = useGit()
  return (
    <Card title="Behaviour" icon={<Settings2 size={16} />} description="Stored in this repository’s .git/config unless marked global. Unset values fall back to your global git config.">
      <div className="flex flex-col divide-y divide-edge/60">
        {SETTINGS.map((s) => {
          const lv = s.globalOnly ? undefined : local[s.key]
          const gv = global[s.key]
          const eff = lv ?? gv ?? ''
          const known = s.options.some((o) => o.value === eff)
          return (
            <div key={s.key} className="flex flex-wrap items-center gap-3 py-2.5">
              <div className="min-w-0 flex-1">
                <p className="text-[12.5px] font-medium text-slate-200">
                  {s.label} <span className="ml-1 font-mono text-[10.5px] font-normal text-slate-600">{s.key}</span>
                </p>
                <p className="text-[11.5px] text-slate-500">{s.hint}</p>
              </div>
              <span className="text-[11px] text-slate-500">{s.globalOnly ? 'global' : lv !== undefined ? 'this repo' : gv !== undefined ? 'inherited · global' : 'git default'}</span>
              <select
                value={known ? eff : eff ? '__custom' : ''}
                disabled={!!busy}
                onChange={(e) => run({ type: 'setConfig', key: s.key, value: e.target.value || null, global: !!s.globalOnly }, { success: `${s.label} saved` })}
                className="net-select !h-8 w-48 !py-1 !text-xs"
                aria-label={s.label}
              >
                <option value="">{s.globalOnly ? 'Not set' : gv !== undefined ? `Inherit (${gv})` : 'Git default'}</option>
                {s.options.map((o) => (
                  <option key={o.value} value={o.value}>
                    {o.label}
                  </option>
                ))}
                {!known && eff && <option value="__custom">{eff}</option>}
              </select>
            </div>
          )
        })}
      </div>
    </Card>
  )
}

// ------------------------------------------------------------------ .gitignore

const IGNORE_PRESETS = ['node_modules/', 'dist/', 'build/', '.next/', 'out/', 'coverage/', '.env', '.env.local', '*.log', '.DS_Store', 'Thumbs.db', '.idea/', '.vscode/', 'target/', '__pycache__/', '*.pyc', '.venv/']

function GitIgnore() {
  const { projectId, epoch, refresh } = useGit()
  const file = useGitRead(() => api.gitReadIgnore(projectId), [projectId, epoch])
  const [text, setText] = useState('')
  const [saving, setSaving] = useState(false)
  const [savedAt, setSavedAt] = useState<number | null>(null)
  const [err, setErr] = useState<string | null>(null)
  useEffect(() => {
    if (file.data) setText(file.data.content)
  }, [file.data])
  const dirty = !!file.data && text !== file.data.content
  const lines = useMemo(() => new Set(text.split(/\r?\n/).map((l) => l.trim())), [text])
  const save = async () => {
    setSaving(true)
    setErr(null)
    const r = await api.gitWriteIgnore(projectId, text)
    setSaving(false)
    if (r.ok) {
      setSavedAt(Date.now())
      await file.reload()
      await refresh()
    } else setErr(r.error)
  }
  return (
    <Card
      title=".gitignore"
      icon={<FileText size={16} />}
      description={file.data ? <span className="font-mono">{file.data.path}{file.data.exists ? '' : ' (will be created)'}</span> : 'Files and folders git should never track.'}
      actions={
        <Btn size="sm" variant="primary" icon={<Save size={13} />} disabled={!dirty} busy={saving} onClick={save}>
          {savedAt && !dirty ? 'Saved' : 'Save'}
        </Btn>
      }
    >
      {file.error ? (
        <p className="font-mono text-xs text-rose-300">{file.error}</p>
      ) : !file.data ? (
        <LoadingRows rows={3} />
      ) : (
        <>
          <div className="mb-2.5 flex flex-wrap gap-1.5">
            {IGNORE_PRESETS.map((p) => {
              const has = lines.has(p)
              return (
                <button
                  key={p}
                  type="button"
                  disabled={has}
                  onClick={() => setText((t) => `${t.replace(/\s*$/, '')}${t.trim() ? '\n' : ''}${p}\n`)}
                  className={`rounded-full border px-2 py-0.5 font-mono text-[11px] transition-colors ${has ? 'border-emerald-500/30 text-emerald-400/80' : 'border-edge text-slate-400 hover:border-accent/50 hover:text-accent'}`}
                  title={has ? 'Already ignored' : `Add ${p}`}
                >
                  {has ? '✓ ' : '+ '}
                  {p}
                </button>
              )
            })}
          </div>
          <textarea
            value={text}
            onChange={(e) => setText(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 's' && (e.ctrlKey || e.metaKey)) {
                e.preventDefault()
                if (dirty) void save()
              }
            }}
            spellCheck={false}
            rows={14}
            className="net-input w-full resize-y font-mono !text-[12.5px] leading-relaxed"
            placeholder={'# one pattern per line\nnode_modules/\n.env'}
          />
          <p className="mt-1.5 text-[11px] text-slate-500">
            {text.split('\n').filter((l) => l.trim() && !l.trim().startsWith('#')).length} patterns · Ctrl+S to save · already-tracked files stay tracked until you remove them from the index.
          </p>
          {err && <p className="mt-2 font-mono text-xs text-rose-300">{err}</p>}
        </>
      )}
    </Card>
  )
}

// ------------------------------------------------------------------ GitHub CLI

function GhAccount() {
  const { gh, ghLoading, loadGh, ghError } = useGit()
  useEffect(() => {
    void loadGh()
  }, [loadGh])
  const active = gh?.accounts.find((a) => a.active)
  return (
    <Card
      title="GitHub account"
      icon={<KeyRound size={16} />}
      description="Pull requests, Actions and issues go through the official GitHub CLI (gh). Its token stays in your system keychain — DevFlow never reads it."
      actions={
        <Btn size="sm" variant="secondary" icon={<RefreshCw size={13} />} busy={ghLoading} onClick={() => loadGh(true)}>
          Check
        </Btn>
      }
    >
      {ghError ? (
        <p className="font-mono text-xs text-rose-300">{ghError}</p>
      ) : !gh ? (
        <LoadingRows rows={1} />
      ) : !gh.installed ? (
        <p className="text-[12.5px] text-slate-400">
          GitHub CLI is not installed — run <span className="font-mono text-slate-200">winget install --id GitHub.cli</span>, then <span className="font-mono text-slate-200">gh auth login</span>.
        </p>
      ) : !gh.authenticated ? (
        <p className="text-[12.5px] text-slate-400">
          Installed ({gh.version?.replace(/^gh version /, '').split(' ')[0]}), not signed in. Run <span className="font-mono text-slate-200">gh auth login --web</span> in a terminal.
        </p>
      ) : (
        <div className="flex items-center gap-3">
          <Avatar name={gh.login ?? '?'} size={36} />
          <div className="min-w-0 flex-1 text-[12.5px]">
            <p className="text-white">
              <span className="font-semibold">{gh.login}</span> <span className="text-slate-500">on {gh.host}</span>
            </p>
            <p className="text-slate-500">
              {active?.scopes ? `scopes: ${active.scopes}` : ''} {active?.gitProtocol ? `· ${active.gitProtocol}` : ''} {gh.version ? `· ${gh.version.replace(/^gh version /, 'gh ').split(' (')[0]}` : ''}
            </p>
          </div>
          {gh.repo && (
            <span className="flex items-center gap-1.5 rounded-lg border border-edge px-2.5 py-1 font-mono text-[11.5px] text-slate-400">
              <GitHubMark size={12} /> {gh.repo.slug}
            </span>
          )}
        </div>
      )}
    </Card>
  )
}

export function SettingsTab() {
  const { projectId, epoch } = useGit()
  const cfg = useGitRead(() => api.gitConfig(projectId), [projectId, epoch])
  return (
    <div className="min-h-0 flex-1 overflow-y-auto">
      <div className="mx-auto flex max-w-4xl flex-col gap-4 p-5">
        {cfg.error && <p className="rounded-lg border border-rose-500/30 bg-rose-500/5 px-3 py-2 font-mono text-xs text-rose-300">{cfg.error}</p>}
        {cfg.data ? <Identity local={cfg.data.local} global={cfg.data.global} /> : <LoadingRows rows={2} />}
        <Remotes />
        {cfg.data && <Behaviour local={cfg.data.local} global={cfg.data.global} />}
        <GitIgnore />
        <GhAccount />
      </div>
    </div>
  )
}
