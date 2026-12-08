import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import {
  AlertTriangle,
  Check,
  CheckCircle2,
  Code2,
  Copy,
  Eye,
  EyeOff,
  FilePlus2,
  FileText,
  Plus,
  RefreshCw,
  Rows3,
  Save,
  Search,
  Trash2,
  Undo2,
} from 'lucide-react'
import { useSearchParams } from 'react-router-dom'
import { api, isElectron } from '../lib/ipc'
import { SkeletonEnvEditor } from './Skeleton'
import { Btn, Dialog } from './data/ui'
import type { EnvFileInfo, EnvLine } from '../shared/types'

// Same rules as the backend parser (crates/projects/src/envfiles.rs), so what the
// editor shows is what the file will contain.
const PAIR_RE = /^[ \t]*(export[ \t]+)?([A-Za-z_][A-Za-z0-9_.]*)[ \t]*=(.*)$/
const KEY_RE = /^[A-Za-z_][A-Za-z0-9_.]*$/
const FILE_RE = /^\.env(\.[A-Za-z0-9_.-]+)?$/
const SUGGESTED_NAMES = ['.env', '.env.local', '.env.development', '.env.development.local', '.env.production', '.env.test', '.env.example']

function parseEnv(text: string): EnvLine[] {
  return text.split('\n').map((line) => {
    const raw = line.endsWith('\r') ? line.slice(0, -1) : line
    const t = raw.trim()
    if (!t) return { type: 'blank', raw }
    if (t.startsWith('#')) return { type: 'comment', raw }
    const m = PAIR_RE.exec(raw)
    return m ? { type: 'pair', key: m[2], value: m[3], raw } : { type: 'raw', raw }
  })
}

/** The text a line will be written as: untouched pairs keep their original text. */
function lineText(l: EnvLine): string {
  if (l.type !== 'pair' || l.key === undefined) return l.raw
  const m = PAIR_RE.exec(l.raw)
  if (m && m[2] === l.key && m[3] === (l.value ?? '')) return l.raw
  return `${m?.[1] ? 'export ' : ''}${l.key}=${l.value ?? ''}`
}

function toText(lines: EnvLine[]) {
  return lines.map(lineText).join('\n')
}

function fmtTime(ms: number) {
  if (!ms) return ''
  const d = new Date(ms)
  return d.toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' })
}

type Pending = { kind: 'select'; name: string } | { kind: 'reload' } | null

export function EnvEditor({ projectId }: { projectId: string }) {
  const [files, setFiles] = useState<EnvFileInfo[]>([])
  const [listLoaded, setListLoaded] = useState(false)
  const [selected, setSelected] = useState('')
  const [lines, setLines] = useState<EnvLine[]>([])
  const [mode, setMode] = useState<'table' | 'text'>('table')
  const [text, setText] = useState('')
  const [revealed, setRevealed] = useState<Set<number>>(new Set())
  const [revealAll, setRevealAll] = useState(false)
  const [dirty, setDirty] = useState(false)
  const [loading, setLoading] = useState(false)
  const [saving, setSaving] = useState(false)
  const [refreshing, setRefreshing] = useState(false)
  const [message, setMessage] = useState<{ ok: boolean; text: string } | null>(null)
  const [pending, setPending] = useState<Pending>(null)
  const [newOpen, setNewOpen] = useState(false)
  const [filter, setFilter] = useState('')
  const [copiedRow, setCopiedRow] = useState<number | null>(null)
  const [examplePairs, setExamplePairs] = useState<Array<{ key: string; value: string }>>([])

  const selectedRef = useRef(selected)
  selectedRef.current = selected
  // `?envFile=.env.local` (Connections → "Open in the .env tab") opens that file first,
  // so a `?focus=KEY` highlight lands in the file that was actually written
  const [params, setParams] = useSearchParams()
  const wantedFileRef = useRef(params.get('envFile'))

  // ---- loading ------------------------------------------------------------------------
  /** Re-read the folder; keeps the current file if it still exists. Returns the list. */
  const loadFiles = useCallback(
    async (prefer?: string) => {
      let list: EnvFileInfo[] = []
      try {
        list = await api.listEnvFiles(projectId)
      } catch (e) {
        setMessage({ ok: false, text: `Could not list .env files: ${e instanceof Error ? e.message : String(e)}` })
      }
      setFiles(list)
      setListLoaded(true)
      const want = prefer ?? selectedRef.current
      const next = list.some((f) => f.name === want) ? want : (list[0]?.name ?? '')
      setSelected(next)
      return { list, next }
    },
    [projectId],
  )

  const loadContent = useCallback(
    async (name: string) => {
      if (!name) {
        setLines([])
        setText('')
        setDirty(false)
        return
      }
      setLoading(true)
      try {
        const res = await api.readEnvFile(projectId, name)
        if (selectedRef.current !== name) return
        setDirty(false)
        setRevealed(new Set())
        setFilter('')
        if (res.ok && res.lines) {
          setLines(res.lines)
          setText(toText(res.lines))
        } else {
          setLines([])
          setText('')
          setMessage({ ok: false, text: res.error ?? 'Could not read file' })
        }
      } catch (e) {
        setMessage({ ok: false, text: e instanceof Error ? e.message : String(e) })
      } finally {
        setLoading(false)
      }
    },
    [projectId],
  )

  // a new project: start from its first file
  useEffect(() => {
    selectedRef.current = ''
    setSelected('')
    setListLoaded(false)
    setMessage(null)
    setExamplePairs([])
    // kept until a list has loaded with it (StrictMode runs this effect twice)
    const wanted = wantedFileRef.current
    void loadFiles(wanted ?? undefined).then(() => {
      if (wantedFileRef.current === wanted) wantedFileRef.current = null
    })
    if (wanted) {
      setParams(
        (cur) => {
          const next = new URLSearchParams(cur)
          next.delete('envFile')
          return next
        },
        { replace: true },
      )
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [projectId, loadFiles])

  // the selected file changed → read it
  useEffect(() => {
    void loadContent(selected)
  }, [selected, loadContent])

  // Load .env.example keys so we can surface missing variables in other env files
  const hasExampleFile = files.some((f) => f.name === '.env.example')
  useEffect(() => {
    if (!hasExampleFile) {
      setExamplePairs([])
      return
    }
    let alive = true
    void api
      .readEnvFile(projectId, '.env.example')
      .then((res) => {
        if (!alive) return
        if (res.ok && res.lines) {
          const seen = new Set<string>()
          const pairs: Array<{ key: string; value: string }> = []
          for (const l of res.lines) {
            const key = l.type === 'pair' ? (l.key ?? '').trim() : ''
            if (key && !seen.has(key)) {
              seen.add(key)
              pairs.push({ key, value: l.value ?? '' })
            }
          }
          setExamplePairs(pairs)
        } else {
          setExamplePairs([])
        }
      })
      .catch(() => {
        if (alive) setExamplePairs([])
      })
    return () => {
      alive = false
    }
  }, [projectId, hasExampleFile])

  /** Refresh = re-read the folder (files added/removed outside DevFlow) AND the open file. */
  async function refreshNow() {
    setRefreshing(true)
    setMessage(null)
    try {
      const { next } = await loadFiles()
      // same file → the effect won't fire, so read it explicitly
      if (next === selectedRef.current) await loadContent(next)
    } finally {
      setRefreshing(false)
    }
  }

  // ---- guarded navigation -------------------------------------------------------------
  function requestSelect(name: string) {
    if (name === selected) return
    if (dirty) setPending({ kind: 'select', name })
    else {
      setMessage(null)
      setSelected(name)
    }
  }
  function requestReload() {
    if (dirty) setPending({ kind: 'reload' })
    else void refreshNow()
  }
  function confirmPending() {
    const p = pending
    setPending(null)
    setDirty(false)
    if (p?.kind === 'select') {
      setMessage(null)
      setSelected(p.name)
    } else if (p?.kind === 'reload') void refreshNow()
  }

  // ---- editing ------------------------------------------------------------------------
  function updatePair(i: number, patch: Partial<EnvLine>) {
    setLines((ls) => ls.map((l, j) => (j === i ? { ...l, ...patch } : l)))
    setDirty(true)
  }
  function removeLine(i: number) {
    setLines((ls) => ls.filter((_, j) => j !== i))
    setDirty(true)
  }
  function addPair() {
    setLines((ls) => {
      // keep the file's final newline last: insert before the trailing blank line
      const at = ls.length && ls[ls.length - 1].type === 'blank' ? ls.length - 1 : ls.length
      return [...ls.slice(0, at), { type: 'pair', key: '', value: '', raw: '' }, ...ls.slice(at)]
    })
    setDirty(true)
  }
  function switchMode(next: 'table' | 'text') {
    if (next === mode) return
    if (next === 'text') setText(toText(lines.filter((l) => l.type !== 'pair' || (l.key ?? '').trim() !== '')))
    else setLines(parseEnv(text))
    setRevealed(new Set())
    setMode(next)
  }

  // ---- validation ---------------------------------------------------------------------
  const current = mode === 'text' ? parseEnv(text) : lines
  const issues = useMemo(() => {
    const out: Record<number, { level: 'error' | 'warn'; text: string }> = {}
    const seen = new Map<string, number>()
    current.forEach((l, i) => {
      if (l.type !== 'pair') return
      const key = (l.key ?? '').trim()
      if (!key) return
      if (!KEY_RE.test(key)) out[i] = { level: 'error', text: 'Use letters, digits, _ or . and do not start with a digit' }
      else if (seen.has(key)) out[i] = { level: 'warn', text: `${key} is also set above — the later value wins` }
      else seen.set(key, i)
    })
    return out
  }, [current])
  const hasErrors = Object.values(issues).some((x) => x.level === 'error')
  const pairCount = current.filter((l) => l.type === 'pair').length
  const unparsed = mode === 'text' ? current.filter((l) => l.type === 'raw').length : 0

  const missingFromExample = useMemo(() => {
    if (!selected || selected === '.env.example' || examplePairs.length === 0) return []
    const present = new Set<string>()
    for (const l of current) {
      if (l.type === 'pair' && l.key?.trim()) present.add(l.key.trim())
    }
    return examplePairs.filter((p) => !present.has(p.key))
  }, [selected, examplePairs, current])

  function addMissingFromExample() {
    if (missingFromExample.length === 0) return
    const additions: EnvLine[] = missingFromExample.map((p) => ({
      type: 'pair',
      key: p.key,
      value: p.value,
      raw: `${p.key}=${p.value}`,
    }))
    if (mode === 'text') {
      const prefix = text.endsWith('\n') || !text ? text : `${text}\n`
      setText(`${prefix}${additions.map((a) => a.raw).join('\n')}\n`)
    } else {
      setLines((ls) => {
        const at = ls.length && ls[ls.length - 1].type === 'blank' ? ls.length - 1 : ls.length
        return [...ls.slice(0, at), ...additions, ...ls.slice(at)]
      })
    }
    setDirty(true)
    setMessage({ ok: true, text: `Added ${additions.length} missing key${additions.length === 1 ? '' : 's'} from .env.example — remember to save.` })
  }

  async function copyValue(i: number, value: string) {
    try {
      await navigator.clipboard.writeText(value)
      setCopiedRow(i)
      setTimeout(() => setCopiedRow((cur) => (cur === i ? null : cur)), 1400)
    } catch {
      /* clipboard unavailable */
    }
  }

  // ---- saving -------------------------------------------------------------------------
  async function save() {
    if (hasErrors) {
      setMessage({ ok: false, text: 'Fix the highlighted variable names first.' })
      return
    }
    const out: EnvLine[] =
      mode === 'text'
        ? text.split('\n').map((l) => ({ type: 'raw', raw: l.endsWith('\r') ? l.slice(0, -1) : l }))
        : lines.filter((l) => l.type !== 'pair' || (l.key ?? '').trim() !== '')
    setSaving(true)
    try {
      const res = await api.writeEnvFile(projectId, selected, out)
      if (res.ok) {
        setDirty(false)
        // read back what is actually on disk (and the new size / time in the list)
        await loadFiles(selected)
        await loadContent(selected)
        setMessage({
          ok: true,
          text: res.backupPath
            ? `Saved ${selected}. The previous version is kept in DevFlow's data folder (last 10 versions), not in the project.`
            : `Saved ${selected}.`,
        })
      } else {
        setMessage({ ok: false, text: res.error ?? 'Save failed' })
      }
    } catch (e) {
      setMessage({ ok: false, text: e instanceof Error ? e.message : String(e) })
    } finally {
      setSaving(false)
    }
  }

  function discard() {
    setDirty(false)
    void loadContent(selected)
  }

  async function createFile(name: string, copyFrom: string | null) {
    let content: EnvLine[] = [{ type: 'comment', raw: '# Environment variables' }, { type: 'blank', raw: '' }]
    if (copyFrom) {
      const src = await api.readEnvFile(projectId, copyFrom)
      if (!src.ok || !src.lines) return src.error ?? `Could not read ${copyFrom}`
      content = src.lines
    }
    const res = await api.writeEnvFile(projectId, name, content)
    if (!res.ok) return res.error ?? `Could not create ${name}`
    setDirty(false)
    await loadFiles(name)
    setMessage({ ok: true, text: `Created ${name}${copyFrom ? ` from ${copyFrom}` : ''}.` })
    return null
  }

  // ---- render -------------------------------------------------------------------------
  const info = files.find((f) => f.name === selected)
  const newDialog = (
    <NewEnvFileDialog
      open={newOpen}
      existing={files.map((f) => f.name)}
      onClose={() => setNewOpen(false)}
      onCreate={async (name, copyFrom) => {
        const err = await createFile(name, copyFrom)
        if (!err) setNewOpen(false)
        return err
      }}
    />
  )

  if (!listLoaded) return <SkeletonEnvEditor />

  if (files.length === 0) {
    return (
      <div className="flex max-w-3xl flex-col items-start gap-3 rounded-xl border border-dashed border-edge p-8">
        <p className="text-sm text-slate-400">No .env files in the project folder.</p>
        <p className="text-xs text-slate-500">DevFlow reads and writes .env, .env.local, .env.development and any other .env.* file in the project root.</p>
        <div className="flex gap-2">
          <Btn variant="primary" icon={<FilePlus2 size={14} />} onClick={() => setNewOpen(true)} disabled={!isElectron}>
            Create an env file
          </Btn>
          <Btn icon={<RefreshCw size={14} className={refreshing ? 'animate-spin' : ''} />} onClick={() => void refreshNow()} disabled={refreshing}>
            Refresh
          </Btn>
        </div>
        {message && <Message message={message} />}
        {newDialog}
      </div>
    )
  }

  return (
    <div className="flex max-w-4xl flex-col gap-3">
      {/* ---- toolbar ---- */}
      <div className="flex flex-wrap items-center gap-2">
        <FileText size={15} className="text-slate-500" />
        <select
          value={selected}
          onChange={(e) => requestSelect(e.target.value)}
          className="rounded-lg border border-edge bg-bg px-3 py-1.5 text-sm text-slate-200 outline-none focus:border-accent/60"
        >
          {files.map((f) => (
            <option key={f.name} value={f.name}>
              {f.name}
            </option>
          ))}
        </select>
        <Btn size="sm" icon={<RefreshCw size={13} className={refreshing || loading ? 'animate-spin' : ''} />} onClick={requestReload} disabled={refreshing} title="Re-read the folder and this file from disk">
          Refresh
        </Btn>
        <Btn size="sm" icon={<FilePlus2 size={13} />} onClick={() => setNewOpen(true)} disabled={!isElectron}>
          New file
        </Btn>
        <div className="ml-auto flex items-center gap-2">
          <div className="flex rounded-lg border border-edge p-0.5 text-xs">
            <button
              onClick={() => switchMode('table')}
              className={`flex items-center gap-1 rounded-md px-2 py-1 ${mode === 'table' ? 'bg-accent/15 text-accent' : 'text-slate-400 hover:text-slate-200'}`}
            >
              <Rows3 size={12} /> Variables
            </button>
            <button
              onClick={() => switchMode('text')}
              className={`flex items-center gap-1 rounded-md px-2 py-1 ${mode === 'text' ? 'bg-accent/15 text-accent' : 'text-slate-400 hover:text-slate-200'}`}
            >
              <Code2 size={12} /> Text
            </button>
          </div>
          {mode === 'table' && (
            <Btn
              size="sm"
              icon={revealAll ? <EyeOff size={13} /> : <Eye size={13} />}
              onClick={() => {
                setRevealAll(!revealAll)
                setRevealed(new Set())
              }}
            >
              {revealAll ? 'Mask values' : 'Reveal all'}
            </Btn>
          )}
        </div>
      </div>
      {info && (
        <p className="-mt-1 text-xs text-slate-500">
          {pairCount} variable{pairCount === 1 ? '' : 's'} · {info.size} bytes · modified {fmtTime(info.mtime)}
          {unparsed > 0 && <span className="text-amber-300"> · {unparsed} line{unparsed === 1 ? '' : 's'} not in KEY=value form (kept as written)</span>}
        </p>
      )}

      {missingFromExample.length > 0 && (
        <div className="flex flex-wrap items-center gap-2 rounded-lg border border-amber-500/30 bg-amber-500/5 px-3 py-2 text-xs text-amber-200">
          <AlertTriangle size={13} className="shrink-0 text-amber-400" />
          <span className="min-w-0 flex-1">
            Missing {missingFromExample.length} key{missingFromExample.length === 1 ? '' : 's'} defined in <span className="font-mono">.env.example</span>:{' '}
            <span className="font-mono text-amber-300/90">
              {missingFromExample
                .slice(0, 4)
                .map((p) => p.key)
                .join(', ')}
              {missingFromExample.length > 4 ? ` +${missingFromExample.length - 4}` : ''}
            </span>
          </span>
          <Btn size="sm" icon={<Plus size={12} />} onClick={addMissingFromExample}>
            Add missing
          </Btn>
        </div>
      )}

      {/* ---- editor ---- */}
      {loading ? (
        <SkeletonEnvEditor />
      ) : mode === 'text' ? (
        <div className="flex flex-col gap-1">
          <textarea
            value={text}
            onChange={(e) => {
              setText(e.target.value)
              setDirty(true)
            }}
            spellCheck={false}
            rows={Math.min(30, Math.max(10, text.split('\n').length + 1))}
            className="w-full resize-y rounded-xl border border-edge bg-panel p-3 font-mono text-xs leading-relaxed text-slate-200 outline-none focus:border-accent/60"
          />
          {Object.entries(issues).map(([i, x]) => (
            <p key={i} className={`text-xs ${x.level === 'error' ? 'text-rose-400' : 'text-amber-300'}`}>
              Line {Number(i) + 1}: {x.text}
            </p>
          ))}
        </div>
      ) : (
        <div className="animate-content-in flex flex-col gap-1.5 rounded-xl border border-edge bg-panel p-3">
          {pairCount > 6 && (
            <div className="relative mb-1">
              <Search size={13} className="pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-slate-500" />
              <input
                value={filter}
                onChange={(e) => setFilter(e.target.value)}
                placeholder="Filter variables by key or value..."
                className="w-full rounded-lg border border-edge bg-bg py-1.5 pr-3 pl-8 text-xs text-slate-200 outline-none focus:border-accent/60"
              />
            </div>
          )}
          {(() => {
            const q = filter.trim().toLowerCase()
            let shownPairs = 0
            const rendered = lines.map((l, i) => {
              if (l.type === 'pair') {
                if (q) {
                  const hay = `${l.key ?? ''} ${l.value ?? ''}`.toLowerCase()
                  if (!hay.includes(q)) return null
                }
                shownPairs += 1
                const show = revealAll || revealed.has(i)
                const issue = issues[i]
                return (
                  <div key={i}>
                    <div className="flex items-center gap-2">
                      <input
                        value={l.key ?? ''}
                        onChange={(e) => updatePair(i, { key: e.target.value.replace(/[^A-Za-z0-9_.]/g, '') })}
                        placeholder="KEY"
                        className={`w-56 rounded-lg border bg-bg px-3 py-1.5 font-mono text-xs text-slate-200 outline-none ${
                          issue ? (issue.level === 'error' ? 'border-rose-500/60' : 'border-amber-500/60') : 'border-edge focus:border-accent/60'
                        }`}
                      />
                      <input
                        type={show ? 'text' : 'password'}
                        value={l.value ?? ''}
                        onChange={(e) => updatePair(i, { value: e.target.value })}
                        placeholder="value"
                        className="min-w-0 flex-1 rounded-lg border border-edge bg-bg px-3 py-1.5 font-mono text-xs text-slate-200 outline-none focus:border-accent/60"
                      />
                      <button
                        onClick={() => void copyValue(i, l.value ?? '')}
                        title={copiedRow === i ? 'Copied' : 'Copy value'}
                        className={copiedRow === i ? 'text-emerald-400' : 'text-slate-500 hover:text-slate-300'}
                      >
                        {copiedRow === i ? <Check size={14} /> : <Copy size={14} />}
                      </button>
                      <button
                        onClick={() =>
                          setRevealed((s) => {
                            const n = new Set(s)
                            if (n.has(i)) n.delete(i)
                            else n.add(i)
                            return n
                          })
                        }
                        title={show ? 'Mask' : 'Reveal'}
                        className="text-slate-500 hover:text-slate-300"
                      >
                        {show ? <EyeOff size={14} /> : <Eye size={14} />}
                      </button>
                      <button onClick={() => removeLine(i)} title="Remove this variable" className="text-slate-500 hover:text-rose-400">
                        <Trash2 size={14} />
                      </button>
                    </div>
                    {issue && <p className={`mt-0.5 ml-1 text-[11px] ${issue.level === 'error' ? 'text-rose-400' : 'text-amber-300'}`}>{issue.text}</p>}
                  </div>
                )
              }
              if (q) return null
              if (l.type === 'comment') {
                return (
                  <div key={i} className="group flex items-center gap-2">
                    <p className="flex-1 truncate px-1 font-mono text-xs text-emerald-600/70" title="Switch to Text to edit comments">
                      {l.raw}
                    </p>
                    <button onClick={() => removeLine(i)} title="Remove this comment" className="text-slate-600 opacity-0 group-hover:opacity-100 hover:text-rose-400">
                      <Trash2 size={12} />
                    </button>
                  </div>
                )
              }
              if (l.type === 'raw') {
                return (
                  <p key={i} className="px-1 font-mono text-xs text-amber-300/70" title="Not in KEY=value form — kept as written. Switch to Text to edit it.">
                    {l.raw}
                  </p>
                )
              }
              return <div key={i} className="h-1.5" />
            })
            return (
              <>
                {rendered}
                {q && shownPairs === 0 && (
                  <p className="py-2 text-center text-xs text-slate-500">No variables matching "{filter}".</p>
                )}
              </>
            )
          })()}

          <button
            onClick={addPair}
            className="mt-1 flex w-fit items-center gap-2 rounded-lg border border-edge px-3 py-1.5 text-xs text-slate-300 hover:border-accent/50"
          >
            <Plus size={13} /> Add variable
          </button>
        </div>
      )}

      {message && <Message message={message} />}

      <div className="flex items-center gap-3">
        <Btn variant="primary" icon={<Save size={14} />} busy={saving} onClick={() => void save()} disabled={!dirty || !isElectron || saving || hasErrors}>
          Save {selected}
        </Btn>
        {dirty && (
          <>
            <Btn icon={<Undo2 size={14} />} onClick={discard} disabled={saving}>
              Discard
            </Btn>
            <span className="text-xs text-amber-300">Unsaved changes</span>
          </>
        )}
        {!isElectron && <span className="text-xs text-slate-500">Saving needs the desktop app.</span>}
      </div>

      <Dialog
        open={!!pending}
        onClose={() => setPending(null)}
        tone="warning"
        title="Discard unsaved changes?"
        description={`${selected} has changes that are not saved. ${pending?.kind === 'select' ? `Opening ${pending.name}` : 'Reloading'} will throw them away.`}
        footer={
          <>
            <Btn onClick={() => setPending(null)}>Keep editing</Btn>
            <Btn variant="danger" onClick={confirmPending}>
              Discard changes
            </Btn>
          </>
        }
      />
      {newDialog}
    </div>
  )
}

function Message({ message }: { message: { ok: boolean; text: string } }) {
  return (
    <p className={`flex items-start gap-2 text-sm ${message.ok ? 'text-emerald-400' : 'text-rose-400'}`}>
      {message.ok ? <CheckCircle2 size={14} className="mt-0.5 shrink-0" /> : <AlertTriangle size={14} className="mt-0.5 shrink-0" />}
      {message.text}
    </p>
  )
}

function NewEnvFileDialog({
  open,
  existing,
  onClose,
  onCreate,
}: {
  open: boolean
  existing: string[]
  onClose: () => void
  onCreate: (name: string, copyFrom: string | null) => Promise<string | null>
}) {
  const firstFree = SUGGESTED_NAMES.find((n) => !existing.includes(n)) ?? '.env.local'
  const [name, setName] = useState(firstFree)
  const [copyFrom, setCopyFrom] = useState<string>('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')

  useEffect(() => {
    if (!open) return
    setName(SUGGESTED_NAMES.find((n) => !existing.includes(n)) ?? '.env.local')
    setCopyFrom(existing.includes('.env.example') ? '.env.example' : '')
    setError('')
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open])

  const trimmed = name.trim()
  const invalid = !FILE_RE.test(trimmed)
  const exists = existing.includes(trimmed)

  async function submit() {
    if (invalid || exists) return
    setBusy(true)
    setError('')
    try {
      const err = await onCreate(trimmed, copyFrom || null)
      if (err) setError(err)
    } finally {
      setBusy(false)
    }
  }

  return (
    <Dialog
      open={open}
      onClose={onClose}
      busy={busy}
      icon={<FilePlus2 size={16} />}
      title="New env file"
      description="The file is created in the project root."
      footer={
        <>
          <Btn onClick={onClose} disabled={busy}>
            Cancel
          </Btn>
          <Btn variant="primary" busy={busy} onClick={() => void submit()} disabled={invalid || exists || busy}>
            Create
          </Btn>
        </>
      }
    >
      <div className="flex flex-col gap-3">
        <div>
          <label className="mb-1 block text-xs text-slate-500">File name</label>
          <input
            value={name}
            onChange={(e) => setName(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter') void submit()
            }}
            list="env-name-suggestions"
            className="w-full rounded-lg border border-edge bg-bg px-3 py-2 font-mono text-sm text-slate-200 outline-none focus:border-accent/60"
          />
          <datalist id="env-name-suggestions">
            {SUGGESTED_NAMES.filter((n) => !existing.includes(n)).map((n) => (
              <option key={n} value={n} />
            ))}
          </datalist>
          {trimmed && invalid && <p className="mt-1 text-xs text-rose-400">Must be .env or .env.something (letters, digits, _ . -).</p>}
          {exists && <p className="mt-1 text-xs text-rose-400">{trimmed} already exists — pick it from the list instead.</p>}
        </div>
        <div>
          <label className="mb-1 block text-xs text-slate-500">Start from</label>
          <select
            value={copyFrom}
            onChange={(e) => setCopyFrom(e.target.value)}
            className="w-full rounded-lg border border-edge bg-bg px-3 py-2 text-sm text-slate-200 outline-none focus:border-accent/60"
          >
            <option value="">An empty file</option>
            {existing.map((n) => (
              <option key={n} value={n}>
                A copy of {n}
              </option>
            ))}
          </select>
        </div>
        {error && <p className="text-xs text-rose-400">{error}</p>}
      </div>
    </Dialog>
  )
}
