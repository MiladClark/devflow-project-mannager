/**
 * Diff viewer: unified or side-by-side, word-level highlights, line numbers,
 * optional wrapping, and — for working-tree / index diffs — hunk and
 * line-level stage / unstage / discard (via `git apply` patches).
 */
import { memo, useEffect, useMemo, useState, type ReactNode } from 'react'
import { create } from 'zustand'
import { AlignJustify, Columns2, FileWarning, Minus, Plus, Undo2, WrapText, X } from 'lucide-react'
import { Btn } from '../data/ui'
import { hunkHighlights, hunkPatch, lineCount, linesPatch, parsePatch, splitRows, type DiffFile, type DiffHunk, type DiffLine, type Seg } from './diff'
import { DiffStat, StatusLetter } from './bits'

// ------------------------------------------------------------------ prefs

interface DiffPrefs {
  mode: 'unified' | 'split'
  wrap: boolean
  ignoreWs: boolean
  set: (p: Partial<Omit<DiffPrefs, 'set'>>) => void
}

const PREFS_KEY = 'devflow.git.diffPrefs'

function loadPrefs(): Pick<DiffPrefs, 'mode' | 'wrap' | 'ignoreWs'> {
  try {
    const v = JSON.parse(localStorage.getItem(PREFS_KEY) ?? '{}')
    return { mode: v.mode === 'split' ? 'split' : 'unified', wrap: !!v.wrap, ignoreWs: !!v.ignoreWs }
  } catch {
    return { mode: 'unified', wrap: false, ignoreWs: false }
  }
}

export const useDiffPrefs = create<DiffPrefs>((set, get) => ({
  ...loadPrefs(),
  set: (p) => {
    set(p)
    const { mode, wrap, ignoreWs } = { ...get(), ...p }
    try {
      localStorage.setItem(PREFS_KEY, JSON.stringify({ mode, wrap, ignoreWs }))
    } catch {
      /* ignore */
    }
  },
}))

export function DiffToolbarToggles({ showWhitespace = true }: { showWhitespace?: boolean }) {
  const { mode, wrap, ignoreWs, set } = useDiffPrefs()
  const btn = (active: boolean) =>
    `press inline-flex h-7 items-center gap-1 rounded-md px-2 text-[11.5px] font-medium transition-colors ${active ? 'bg-accent/15 text-accent' : 'text-slate-400 hover:bg-panel2 hover:text-slate-200'}`
  return (
    <div className="flex items-center gap-0.5">
      <button type="button" className={btn(mode === 'unified')} onClick={() => set({ mode: 'unified' })} title="Unified view">
        <AlignJustify size={13} /> Unified
      </button>
      <button type="button" className={btn(mode === 'split')} onClick={() => set({ mode: 'split' })} title="Side-by-side view">
        <Columns2 size={13} /> Split
      </button>
      <span className="mx-1 h-4 w-px bg-edge" />
      <button type="button" className={btn(wrap)} onClick={() => set({ wrap: !wrap })} title="Wrap long lines">
        <WrapText size={13} />
      </button>
      {showWhitespace && (
        <button type="button" className={btn(ignoreWs)} onClick={() => set({ ignoreWs: !ignoreWs })} title="Hide whitespace-only changes">
          <span className="font-mono text-[11px]">␣</span> {ignoreWs ? 'Whitespace hidden' : 'Whitespace'}
        </button>
      )}
    </div>
  )
}

// ------------------------------------------------------------------ rendering

export type HunkActionKind = 'worktree' | 'index'

export interface DiffActions {
  kind: HunkActionKind
  /** apply a patch: stage (forward, cached), unstage (reverse, cached), discard (reverse, worktree) */
  apply: (patch: string, action: 'stage' | 'unstage' | 'discard') => void
  busy?: boolean
}

function segs(text: string, s: Seg[] | undefined, kind: 'add' | 'del'): ReactNode {
  if (!s) return text || ' '
  return s.map((x, i) =>
    x.hl ? (
      <span key={i} className={kind === 'add' ? 'rounded-[2px] bg-emerald-400/30' : 'rounded-[2px] bg-rose-400/30'}>
        {x.text}
      </span>
    ) : (
      <span key={i}>{x.text}</span>
    ),
  )
}

const ROW_BG: Record<DiffLine['kind'], string> = {
  add: 'bg-emerald-500/[0.09]',
  del: 'bg-rose-500/[0.09]',
  ctx: '',
}
const GUTTER_BG: Record<DiffLine['kind'], string> = {
  add: 'bg-emerald-500/[0.14] text-emerald-300/70',
  del: 'bg-rose-500/[0.14] text-rose-300/70',
  ctx: 'text-slate-600',
}

interface HunkProps {
  file: DiffFile
  hunk: DiffHunk
  hi: number
  mode: 'unified' | 'split'
  wrap: boolean
  actions?: DiffActions
  selected: Set<string>
  onToggle: (key: string, shift: boolean) => void
}

const HunkView = memo(function HunkView({ file, hunk, hi, mode, wrap, actions, selected, onToggle }: HunkProps) {
  const hl = useMemo(() => hunkHighlights(hunk), [hunk])
  const textCls = `${wrap ? 'whitespace-pre-wrap break-all' : 'whitespace-pre'} px-2 font-mono text-[12px] leading-[19px] text-slate-300`
  const canSelect = !!actions
  const gutterBtn = (l: DiffLine, idx: number, n: number | undefined) => {
    const key = `${hi}:${idx}`
    const sel = selected.has(key)
    const changed = l.kind !== 'ctx'
    return (
      <td
        className={`w-[1%] min-w-[44px] border-r border-edge/60 px-2 text-right font-mono text-[11px] leading-[19px] whitespace-nowrap select-none ${GUTTER_BG[l.kind]} ${
          canSelect && changed ? 'cursor-pointer hover:!bg-accent/25' : ''
        } ${sel ? '!bg-accent/35 !text-white' : ''}`}
        onClick={canSelect && changed ? (e) => onToggle(key, e.shiftKey) : undefined}
        title={canSelect && changed ? 'Click to select this line (Shift-click for a range)' : undefined}
      >
        {n ?? ''}
      </td>
    )
  }

  return (
    <tbody>
      <tr className="sticky top-0 z-[1]">
        <td colSpan={mode === 'split' ? 4 : 3} className="border-y border-edge/60 bg-sky-500/[0.07] px-2 py-1">
          <div className="flex items-center gap-2">
            <span className="min-w-0 flex-1 truncate font-mono text-[11.5px] text-sky-300/80">
              {`@@ -${hunk.oldStart},${hunk.oldLines} +${hunk.newStart},${hunk.newLines} @@`}
              {hunk.section && <span className="ml-2 text-slate-500">{hunk.section}</span>}
            </span>
            {actions && file.status === 'M' && !file.binary && (
              <span className="flex shrink-0 items-center gap-1">
                {actions.kind === 'worktree' ? (
                  <>
                    <Btn size="xs" variant="ghost" icon={<Undo2 size={12} />} disabled={actions.busy} onClick={() => actions.apply(hunkPatch(file, hi), 'discard')} className="hover:!text-rose-300">
                      Discard hunk
                    </Btn>
                    <Btn size="xs" variant="success-soft" icon={<Plus size={12} />} disabled={actions.busy} onClick={() => actions.apply(hunkPatch(file, hi), 'stage')}>
                      Stage hunk
                    </Btn>
                  </>
                ) : (
                  <Btn size="xs" variant="ghost" icon={<Minus size={12} />} disabled={actions.busy} onClick={() => actions.apply(hunkPatch(file, hi), 'unstage')}>
                    Unstage hunk
                  </Btn>
                )}
              </span>
            )}
          </div>
        </td>
      </tr>
      {mode === 'unified'
        ? hunk.lines.map((l, i) => (
            <tr key={i} className={ROW_BG[l.kind]}>
              {gutterBtn(l, i, l.oldNo)}
              {gutterBtn(l, i, l.newNo)}
              <td className={textCls}>
                <span className={`mr-2 inline-block w-2 select-none ${l.kind === 'add' ? 'text-emerald-400' : l.kind === 'del' ? 'text-rose-400' : 'text-transparent'}`}>
                  {l.kind === 'add' ? '+' : l.kind === 'del' ? '-' : ' '}
                </span>
                {l.kind === 'ctx' ? l.text || ' ' : segs(l.text, hl.get(i), l.kind)}
                {l.noNewline && <span className="ml-2 rounded bg-slate-500/15 px-1 text-[10px] text-slate-500" title="No newline at end of file">⏎̸</span>}
              </td>
            </tr>
          ))
        : splitRows(hunk).map((r, i) => (
            <tr key={i}>
              {r.left ? gutterBtn(r.left.line, r.left.index, r.left.line.oldNo) : <td className="w-[1%] min-w-[44px] border-r border-edge/60 bg-slate-500/[0.04]" />}
              <td className={`${textCls} w-1/2 border-r border-edge/60 ${r.left ? ROW_BG[r.left.line.kind] : 'bg-slate-500/[0.04]'}`}>
                {r.left ? (r.left.line.kind === 'ctx' ? r.left.line.text || ' ' : segs(r.left.line.text, hl.get(r.left.index), 'del')) : ''}
              </td>
              {r.right ? gutterBtn(r.right.line, r.right.index, r.right.line.newNo) : <td className="w-[1%] min-w-[44px] border-r border-edge/60 bg-slate-500/[0.04]" />}
              <td className={`${textCls} w-1/2 ${r.right ? ROW_BG[r.right.line.kind] : 'bg-slate-500/[0.04]'}`}>
                {r.right ? (r.right.line.kind === 'ctx' ? r.right.line.text || ' ' : segs(r.right.line.text, hl.get(r.right.index), 'add')) : ''}
              </td>
            </tr>
          ))}
    </tbody>
  )
})

const BIG_FILE_LINES = 1500

export function FileDiff({
  file,
  actions,
  header = true,
  defaultCollapsed = false,
  headerExtra,
}: {
  file: DiffFile
  actions?: DiffActions
  header?: boolean
  defaultCollapsed?: boolean
  headerExtra?: ReactNode
}) {
  const { mode, wrap } = useDiffPrefs()
  const big = lineCount(file) > BIG_FILE_LINES
  const [collapsed, setCollapsed] = useState(defaultCollapsed)
  const [showBig, setShowBig] = useState(false)
  const [selected, setSelected] = useState<Set<string>>(new Set())
  const [anchor, setAnchor] = useState<string | null>(null)

  // a new diff for the same file invalidates the selection
  useEffect(() => {
    setSelected(new Set())
    setAnchor(null)
  }, [file])

  const toggle = (key: string, shift: boolean) => {
    setSelected((prev) => {
      const next = new Set(prev)
      if (shift && anchor && anchor.split(':')[0] === key.split(':')[0]) {
        const [h, a] = anchor.split(':').map(Number)
        const b = Number(key.split(':')[1])
        const [lo, hi2] = a < b ? [a, b] : [b, a]
        for (let i = lo; i <= hi2; i++) if (file.hunks[h].lines[i]?.kind !== 'ctx') next.add(`${h}:${i}`)
      } else if (next.has(key)) next.delete(key)
      else next.add(key)
      return next
    })
    setAnchor(key)
  }

  const selCount = selected.size
  const applyLines = (action: 'stage' | 'unstage' | 'discard') => {
    if (!actions) return
    const p = linesPatch(file, selected, action !== 'stage')
    if (p) actions.apply(p, action)
    setSelected(new Set())
  }

  const body = (() => {
    if (file.binary) return <p className="flex items-center gap-2 px-4 py-6 text-xs text-slate-500"><FileWarning size={14} /> Binary file — no text diff.</p>
    if (!file.hunks.length)
      return (
        <p className="px-4 py-5 text-xs text-slate-500">
          {file.status === 'R' ? 'Renamed without content changes.' : file.oldMode !== file.newMode && file.newMode ? `File mode changed ${file.oldMode ?? ''} → ${file.newMode}.` : 'No content changes.'}
        </p>
      )
    if (big && !showBig)
      return (
        <div className="flex flex-col items-center gap-2 px-4 py-8 text-center">
          <p className="text-xs text-slate-500">Large diff — {lineCount(file).toLocaleString()} lines.</p>
          <Btn size="sm" onClick={() => setShowBig(true)}>
            Load diff
          </Btn>
        </div>
      )
    return (
      <div className="overflow-x-auto">
        <table className="w-full border-collapse" style={{ tableLayout: mode === 'split' ? 'fixed' : 'auto' }}>
          {mode === 'split' && (
            <colgroup>
              <col style={{ width: 52 }} />
              <col />
              <col style={{ width: 52 }} />
              <col />
            </colgroup>
          )}
          {file.hunks.map((h, hi) => (
            <HunkView key={hi} file={file} hunk={h} hi={hi} mode={mode} wrap={wrap} actions={actions} selected={selected} onToggle={toggle} />
          ))}
        </table>
      </div>
    )
  })()

  return (
    <div className="overflow-hidden rounded-xl border border-edge bg-panel">
      {header && (
        <div className="flex items-center gap-2 border-b border-edge bg-panel2/60 px-3 py-2">
          <button type="button" onClick={() => setCollapsed((c) => !c)} className="flex min-w-0 flex-1 items-center gap-2 text-left" title={collapsed ? 'Expand' : 'Collapse'}>
            <StatusLetter code={file.status} />
            <span className="min-w-0 truncate font-mono text-[12px] text-slate-200 select-text">
              {file.status === 'R' || file.status === 'C' ? (
                <>
                  <span className="text-slate-500">{file.oldPath}</span> → {file.newPath}
                </>
              ) : (
                file.path
              )}
            </span>
            {file.similarity != null && file.status === 'R' && <span className="shrink-0 text-[10.5px] text-slate-500">{file.similarity}% similar</span>}
          </button>
          {headerExtra}
          <DiffStat add={file.additions} del={file.deletions} />
        </div>
      )}
      {actions && selCount > 0 && (
        <div className="flex items-center gap-2 border-b border-accent/30 bg-accent/10 px-3 py-1.5 text-[12px] text-accent">
          <span className="font-medium">
            {selCount} line{selCount === 1 ? '' : 's'} selected
          </span>
          <span className="flex-1" />
          {actions.kind === 'worktree' ? (
            <>
              <Btn size="xs" variant="ghost" icon={<Undo2 size={12} />} onClick={() => applyLines('discard')} disabled={actions.busy}>
                Discard lines
              </Btn>
              <Btn size="xs" variant="success-soft" icon={<Plus size={12} />} onClick={() => applyLines('stage')} disabled={actions.busy}>
                Stage lines
              </Btn>
            </>
          ) : (
            <Btn size="xs" variant="ghost" icon={<Minus size={12} />} onClick={() => applyLines('unstage')} disabled={actions.busy}>
              Unstage lines
            </Btn>
          )}
          <button type="button" className="rounded p-0.5 text-accent/70 hover:text-accent" onClick={() => setSelected(new Set())} aria-label="Clear selection">
            <X size={13} />
          </button>
        </div>
      )}
      {!collapsed && body}
    </div>
  )
}

/** Renders a whole patch (one or many files). */
export function PatchView({
  patch,
  actions,
  truncated,
  empty = 'No changes.',
  collapseAfter = 12,
}: {
  patch: string
  actions?: DiffActions
  truncated?: boolean
  empty?: ReactNode
  collapseAfter?: number
}) {
  const files = useMemo(() => parsePatch(patch), [patch])
  if (!files.length) return <p className="px-4 py-10 text-center text-xs text-slate-500">{empty}</p>
  return (
    <div className="flex flex-col gap-3">
      {truncated && (
        <p className="rounded-lg border border-amber-500/30 bg-amber-500/10 px-3 py-2 text-[12px] text-amber-300">This diff is very large — only the first part is shown.</p>
      )}
      {files.map((f, i) => (
        <FileDiff key={`${f.path}:${i}`} file={f} actions={actions} defaultCollapsed={files.length > collapseAfter && i >= collapseAfter} />
      ))}
    </div>
  )
}
