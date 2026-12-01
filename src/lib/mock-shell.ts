/**
 * Browser-preview PTY simulator. Explorer database shells (`dataOpenShell`) and
 * container shells (`dockerShell`) return a session id the real TerminalView
 * can attach to; this module answers the term* calls for those ids with a
 * tiny line-based REPL. Every other session id falls through to the base mock.
 */

type DataCb = (sessionId: string, data: string) => void
type ExitCb = (sessionId: string, code: number) => void

type Reply = string | null | 'exit'

export interface MockShellSpec {
  banner: string
  /** a function when the prompt changes (e.g. `\c otherdb`) */
  prompt: string | (() => string)
  /** reply for a submitted line; return null for no output, 'exit' to end the session */
  respond: (line: string) => Reply | Promise<Reply>
}

const promptOf = (s: MockShellSpec) => (typeof s.prompt === 'function' ? s.prompt() : s.prompt)

interface Session extends MockShellSpec {
  buffer: string
  line: string
}

export interface TermApiSlice {
  termGetBuffer(sessionId: string): Promise<string>
  termWrite(sessionId: string, data: string): void
  termResize(sessionId: string, cols: number, rows: number): Promise<void>
  termDispose(sessionId: string): Promise<void>
  onTermData(cb: DataCb): () => void
  onTermExit(cb: ExitCb): () => void
}

const sessions = new Map<string, Session>()
const dataListeners = new Set<DataCb>()
const exitListeners = new Set<ExitCb>()
let seq = 0

function emit(id: string, data: string) {
  const s = sessions.get(id)
  if (s) s.buffer = (s.buffer + data).slice(-200_000)
  dataListeners.forEach((cb) => cb(id, data))
}

/** Start a simulated session; returns its id. */
export function openMockShell(spec: MockShellSpec): string {
  const id = `mock-sh-${Date.now().toString(36)}-${++seq}`
  sessions.set(id, { ...spec, buffer: '', line: '' })
  // the banner arrives like real PTY output (after the view has attached)
  setTimeout(() => emit(id, `${spec.banner.replace(/\n/g, '\r\n')}\r\n${promptOf(spec)}`), 60)
  return id
}

function handleInput(id: string, data: string) {
  const s = sessions.get(id)
  if (!s) return
  for (const ch of data) {
    if (ch === '\r') {
      const line = s.line
      s.line = ''
      emit(id, '\r\n')
      const finish = (out: Reply) => {
        if (out === 'exit') {
          emit(id, '\x1b[90mbye\x1b[0m\r\n')
          setTimeout(() => {
            exitListeners.forEach((cb) => cb(id, 0))
            sessions.delete(id)
          }, 50)
          return
        }
        if (out) emit(id, out.replace(/\r?\n/g, '\r\n') + '\r\n')
        emit(id, promptOf(s))
      }
      const out = s.respond(line)
      if (out instanceof Promise) void out.then(finish, (e: unknown) => finish(`ERROR: ${String(e)}`))
      else finish(out)
    } else if (ch === '\x7f' || ch === '\b') {
      if (s.line.length) {
        s.line = s.line.slice(0, -1)
        emit(id, '\b \b')
      }
    } else if (ch === '\x03') {
      s.line = ''
      emit(id, '^C\r\n' + promptOf(s))
    } else if (ch === '\x1b') {
      // ignore escape sequences (arrow keys) in the simulator
      return
    } else if (ch >= ' ') {
      s.line += ch
      emit(id, ch)
    }
  }
}

/** Wraps the base mock's terminal functions so simulated sessions work in TerminalView. */
export function wrapTerminal<T extends TermApiSlice>(base: T): TermApiSlice {
  return {
    termGetBuffer: async (id) => (sessions.has(id) ? (sessions.get(id)?.buffer ?? '') : base.termGetBuffer(id)),
    termWrite: (id, data) => (sessions.has(id) ? handleInput(id, data) : base.termWrite(id, data)),
    termResize: async (id, cols, rows) => (sessions.has(id) ? undefined : base.termResize(id, cols, rows)),
    termDispose: async (id) => {
      if (sessions.has(id)) {
        sessions.delete(id)
        return
      }
      return base.termDispose(id)
    },
    onTermData: (cb) => {
      dataListeners.add(cb)
      const off = base.onTermData(cb)
      return () => {
        dataListeners.delete(cb)
        off()
      }
    },
    onTermExit: (cb) => {
      exitListeners.add(cb)
      const off = base.onTermExit(cb)
      return () => {
        exitListeners.delete(cb)
        off()
      }
    },
  }
}

/** A plausible ASCII table (psql style) for simulated query output. */
export function asciiTable(columns: string[], rows: (string | number | null)[][]): string {
  const cells = rows.map((r) => r.map((v) => (v == null ? '' : String(v))))
  const widths = columns.map((c, i) => Math.max(c.length, ...cells.map((r) => (r[i] ?? '').length)))
  const head = ' ' + columns.map((c, i) => c.padEnd(widths[i])).join(' | ')
  const sep = widths.map((w) => '-'.repeat(w + 2)).join('+')
  const body = cells.map((r) => ' ' + r.map((v, i) => v.padEnd(widths[i])).join(' | '))
  return [head, sep, ...body, `(${rows.length} row${rows.length === 1 ? '' : 's'})`].join('\n')
}
