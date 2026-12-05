/**
 * Unified-diff parsing for the Git workspace: files → hunks → lines with old /
 * new line numbers, word-level intra-line highlights, split-view rows and the
 * partial patches `git apply` needs to stage / unstage / discard a hunk or a
 * hand-picked set of lines.
 */

export type LineKind = 'ctx' | 'add' | 'del'

export interface DiffLine {
  kind: LineKind
  text: string
  oldNo?: number
  newNo?: number
  /** followed by "\ No newline at end of file" */
  noNewline?: boolean
}

export interface DiffHunk {
  header: string
  oldStart: number
  oldLines: number
  newStart: number
  newLines: number
  /** the function / section name git prints after the second @@ */
  section: string
  lines: DiffLine[]
}

export interface DiffFile {
  oldPath: string
  newPath: string
  /** the path to show (new path, or old path for a deletion) */
  path: string
  status: 'A' | 'D' | 'M' | 'R' | 'C'
  binary: boolean
  similarity?: number
  oldMode?: string
  newMode?: string
  /** the header lines (diff --git … +++ b/…) — reused when building partial patches */
  header: string[]
  hunks: DiffHunk[]
  additions: number
  deletions: number
}

function unquote(p: string): string {
  let s = p.trim()
  if (s.startsWith('"') && s.endsWith('"')) {
    s = s
      .slice(1, -1)
      .replace(/\\t/g, '\t')
      .replace(/\\n/g, '\n')
      .replace(/\\"/g, '"')
      .replace(/\\\\/g, '\\')
  }
  return s
}

function stripPrefix(p: string): string {
  const s = unquote(p)
  if (s === '/dev/null') return s
  return s.replace(/^[abciow]\//, '')
}

/** `diff --git a/x b/y` → [x, y] (paths may contain spaces; a/ and b/ halves are equal unless renamed). */
function gitHeaderPaths(line: string): [string, string] {
  const rest = line.slice('diff --git '.length)
  if (rest.startsWith('"')) {
    const m = /^("(?:[^"\\]|\\.)*")\s+(.+)$/.exec(rest)
    if (m) return [stripPrefix(m[1]), stripPrefix(m[2])]
  }
  const half = Math.floor(rest.length / 2)
  // try the exact middle split first (same path on both sides)
  if (rest[half] === ' ') {
    const a = rest.slice(0, half)
    const b = rest.slice(half + 1)
    if (a.slice(2) === b.slice(2)) return [stripPrefix(a), stripPrefix(b)]
  }
  const idx = rest.indexOf(' b/')
  if (idx > 0) return [stripPrefix(rest.slice(0, idx)), stripPrefix(rest.slice(idx + 1))]
  const parts = rest.split(' ')
  return [stripPrefix(parts[0] ?? ''), stripPrefix(parts[1] ?? parts[0] ?? '')]
}

const HUNK_RE = /^@@+ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@+ ?(.*)$/

export function parsePatch(text: string): DiffFile[] {
  const files: DiffFile[] = []
  if (!text) return files
  const lines = text.replace(/\r\n/g, '\n').split('\n')
  let file: DiffFile | null = null
  let hunk: DiffHunk | null = null
  let oldNo = 0
  let newNo = 0

  const finish = () => {
    if (file) {
      if (file.oldPath === '/dev/null') file.status = 'A'
      else if (file.newPath === '/dev/null') file.status = 'D'
      file.path = file.status === 'D' ? file.oldPath : file.newPath
      files.push(file)
    }
    file = null
    hunk = null
  }

  for (let i = 0; i < lines.length; i++) {
    const line = lines[i]
    if (line.startsWith('diff --git ') || line.startsWith('diff --cc ') || line.startsWith('diff --combined ')) {
      finish()
      const [a, b] = line.startsWith('diff --git ') ? gitHeaderPaths(line) : [line.split(' ').pop() ?? '', line.split(' ').pop() ?? '']
      file = { oldPath: a, newPath: b, path: b, status: 'M', binary: false, header: [line], hunks: [], additions: 0, deletions: 0 }
      continue
    }
    if (!file) continue
    const f: DiffFile = file
    if (!hunk) {
      // header section
      if (line.startsWith('@@')) {
        // fall through to hunk parsing below
      } else {
        if (line.startsWith('new file mode')) {
          f.status = 'A'
          f.newMode = line.slice(14).trim()
        } else if (line.startsWith('deleted file mode')) {
          f.status = 'D'
          f.oldMode = line.slice(18).trim()
        } else if (line.startsWith('old mode')) f.oldMode = line.slice(9).trim()
        else if (line.startsWith('new mode')) f.newMode = line.slice(9).trim()
        else if (line.startsWith('rename from ')) {
          f.status = 'R'
          f.oldPath = unquote(line.slice(12))
        } else if (line.startsWith('rename to ')) {
          f.status = 'R'
          f.newPath = unquote(line.slice(10))
        } else if (line.startsWith('copy from ')) {
          f.status = 'C'
          f.oldPath = unquote(line.slice(10))
        } else if (line.startsWith('copy to ')) {
          f.status = 'C'
          f.newPath = unquote(line.slice(8))
        } else if (line.startsWith('similarity index ')) f.similarity = parseInt(line.slice(17), 10)
        else if (line.startsWith('--- ')) f.oldPath = stripPrefix(line.slice(4).replace(/\t.*$/, ''))
        else if (line.startsWith('+++ ')) f.newPath = stripPrefix(line.slice(4).replace(/\t.*$/, ''))
        else if (line.startsWith('Binary files ') || line.startsWith('GIT binary patch')) f.binary = true
        if (line) f.header.push(line)
        continue
      }
    }
    if (line.startsWith('@@')) {
      const m = HUNK_RE.exec(line)
      if (!m) continue
      hunk = {
        header: line,
        oldStart: Number(m[1]),
        oldLines: m[2] === undefined ? 1 : Number(m[2]),
        newStart: Number(m[3]),
        newLines: m[4] === undefined ? 1 : Number(m[4]),
        section: m[5] ?? '',
        lines: [],
      }
      oldNo = hunk.oldStart
      newNo = hunk.newStart
      f.hunks.push(hunk)
      continue
    }
    const h: DiffHunk | null = hunk
    if (!h) continue
    const c = line[0]
    if (c === '+') {
      h.lines.push({ kind: 'add', text: line.slice(1), newNo: newNo++ })
      f.additions++
    } else if (c === '-') {
      h.lines.push({ kind: 'del', text: line.slice(1), oldNo: oldNo++ })
      f.deletions++
    } else if (c === ' ') {
      h.lines.push({ kind: 'ctx', text: line.slice(1), oldNo: oldNo++, newNo: newNo++ })
    } else if (c === '\\') {
      const last = h.lines[h.lines.length - 1]
      if (last) last.noNewline = true
    } else if (line === '' && i === lines.length - 1) {
      // trailing newline of the whole patch
    } else if (line === '') {
      // an empty context line whose leading space was stripped by an editor
      h.lines.push({ kind: 'ctx', text: '', oldNo: oldNo++, newNo: newNo++ })
    }
  }
  finish()
  return files
}

// ------------------------------------------------------------------ partial patches

function fileHeader(f: DiffFile): string[] {
  // keep diff --git / mode / index / ---/+++ lines, drop similarity & rename lines for M files
  return f.header.filter((l) => !l.startsWith('similarity index') && !l.startsWith('dissimilarity index'))
}

function hunkText(h: DiffHunk, lines: DiffLine[]): string[] {
  let oldCount = 0
  let newCount = 0
  const body: string[] = []
  for (const l of lines) {
    const prefix = l.kind === 'add' ? '+' : l.kind === 'del' ? '-' : ' '
    if (l.kind !== 'add') oldCount++
    if (l.kind !== 'del') newCount++
    body.push(prefix + l.text)
    if (l.noNewline) body.push('\\ No newline at end of file')
  }
  const section = h.section ? ` ${h.section}` : ''
  return [`@@ -${h.oldStart},${oldCount} +${h.newStart},${newCount} @@${section}`, ...body]
}

/** A patch holding just one hunk, for `git apply [--cached] [--reverse]`. */
export function hunkPatch(f: DiffFile, hunkIndex: number): string {
  const h = f.hunks[hunkIndex]
  return [...fileHeader(f), ...hunkText(h, h.lines)].join('\n') + '\n'
}

/**
 * A patch holding only the selected changed lines of the file.
 * `reverse` = the patch will be applied with --reverse (unstage / discard):
 * unselected additions become context and unselected deletions vanish;
 * forward (stage) it's the other way around.
 */
export function linesPatch(f: DiffFile, selected: Set<string>, reverse: boolean): string | null {
  const out: string[] = []
  let any = false
  f.hunks.forEach((h, hi) => {
    const keep: DiffLine[] = []
    let changed = false
    h.lines.forEach((l, li) => {
      const sel = selected.has(`${hi}:${li}`)
      if (l.kind === 'ctx') keep.push(l)
      else if (sel) {
        keep.push(l)
        changed = true
      } else if (l.kind === 'del' && !reverse) keep.push({ ...l, kind: 'ctx' })
      else if (l.kind === 'add' && reverse) keep.push({ ...l, kind: 'ctx' })
      // else: drop
    })
    if (changed) {
      any = true
      out.push(...hunkText(h, keep))
    }
  })
  if (!any) return null
  return [...fileHeader(f), ...out].join('\n') + '\n'
}

// ------------------------------------------------------------------ intra-line highlights

export interface Seg {
  text: string
  hl: boolean
}

const TOKEN_RE = /[A-Za-z0-9_$]+|\s+|[^A-Za-z0-9_$\s]/g

function tokens(s: string): string[] {
  return s.match(TOKEN_RE) ?? []
}

/** Word-level diff of two lines → highlighted segments for each side (null when too different). */
export function wordDiff(a: string, b: string): [Seg[], Seg[]] | null {
  if (a.length > 600 || b.length > 600) return null
  const ta = tokens(a)
  const tb = tokens(b)
  const n = ta.length
  const m = tb.length
  if (n * m > 60_000) return null
  const dp: Uint16Array[] = Array.from({ length: n + 1 }, () => new Uint16Array(m + 1))
  for (let i = n - 1; i >= 0; i--)
    for (let j = m - 1; j >= 0; j--) dp[i][j] = ta[i] === tb[j] ? dp[i + 1][j + 1] + 1 : Math.max(dp[i + 1][j], dp[i][j + 1])
  const common = dp[0][0]
  const sameChars = (() => {
    let c = 0
    let i = 0
    let j = 0
    while (i < n && j < m) {
      if (ta[i] === tb[j]) {
        c += ta[i].length
        i++
        j++
      } else if (dp[i + 1][j] >= dp[i][j + 1]) i++
      else j++
    }
    return c
  })()
  if (!common || sameChars / Math.max(1, Math.max(a.length, b.length)) < 0.35) return null
  const sa: Seg[] = []
  const sb: Seg[] = []
  const push = (arr: Seg[], text: string, hl: boolean) => {
    const last = arr[arr.length - 1]
    if (last && last.hl === hl) last.text += text
    else arr.push({ text, hl })
  }
  let i = 0
  let j = 0
  while (i < n || j < m) {
    if (i < n && j < m && ta[i] === tb[j]) {
      push(sa, ta[i], false)
      push(sb, tb[j], false)
      i++
      j++
    } else if (j < m && (i >= n || dp[i][j + 1] >= dp[i + 1][j])) {
      push(sb, tb[j], true)
      j++
    } else {
      push(sa, ta[i], true)
      i++
    }
  }
  return [sa, sb]
}

/** Intra-line segments for every changed line of a hunk, keyed by line index. */
export function hunkHighlights(h: DiffHunk): Map<number, Seg[]> {
  const out = new Map<number, Seg[]>()
  const ls = h.lines
  let i = 0
  while (i < ls.length) {
    if (ls[i].kind !== 'del') {
      i++
      continue
    }
    const delStart = i
    while (i < ls.length && ls[i].kind === 'del') i++
    const addStart = i
    while (i < ls.length && ls[i].kind === 'add') i++
    const dels = addStart - delStart
    const adds = i - addStart
    const pairs = Math.min(dels, adds)
    if (pairs === 0 || Math.max(dels, adds) > pairs * 3) continue
    for (let k = 0; k < pairs; k++) {
      const r = wordDiff(ls[delStart + k].text, ls[addStart + k].text)
      if (r) {
        out.set(delStart + k, r[0])
        out.set(addStart + k, r[1])
      }
    }
  }
  return out
}

// ------------------------------------------------------------------ split view

export interface SplitRow {
  left?: { line: DiffLine; index: number }
  right?: { line: DiffLine; index: number }
}

export function splitRows(h: DiffHunk): SplitRow[] {
  const rows: SplitRow[] = []
  const ls = h.lines
  let i = 0
  while (i < ls.length) {
    const l = ls[i]
    if (l.kind === 'ctx') {
      rows.push({ left: { line: l, index: i }, right: { line: l, index: i } })
      i++
      continue
    }
    const dels: number[] = []
    const adds: number[] = []
    while (i < ls.length && ls[i].kind === 'del') dels.push(i++)
    while (i < ls.length && ls[i].kind === 'add') adds.push(i++)
    const n = Math.max(dels.length, adds.length)
    for (let k = 0; k < n; k++) {
      rows.push({
        left: dels[k] !== undefined ? { line: ls[dels[k]], index: dels[k] } : undefined,
        right: adds[k] !== undefined ? { line: ls[adds[k]], index: adds[k] } : undefined,
      })
    }
  }
  return rows
}

export function lineCount(f: DiffFile): number {
  return f.hunks.reduce((s, h) => s + h.lines.length, 0)
}

/** Split a multi-file patch back into per-file text keyed by path. */
export function patchByFile(text: string): Map<string, DiffFile> {
  const m = new Map<string, DiffFile>()
  for (const f of parsePatch(text)) m.set(f.path, f)
  return m
}
