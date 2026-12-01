import { useEffect, useRef } from 'react'
import { Terminal as XTerm, type ITheme } from '@xterm/xterm'
import { FitAddon } from '@xterm/addon-fit'
import { api } from '../lib/ipc'
import { subscribeTheme } from '../lib/theme'
import '@xterm/xterm/css/xterm.css'

/** Resolve a CSS colour expression (vars, color-mix…) to rgba() — xterm paints to
 *  a canvas and cannot read CSS variables itself. */
function resolveColor(expr: string, alpha = 1): string {
  const probe = document.createElement('span')
  probe.style.color = expr
  probe.style.display = 'none'
  document.body.appendChild(probe)
  const computed = getComputedStyle(probe).color
  probe.remove()
  const ctx = document.createElement('canvas').getContext('2d')
  if (!ctx) return computed
  ctx.fillStyle = computed
  ctx.fillRect(0, 0, 1, 1)
  const [r, g, b, a] = ctx.getImageData(0, 0, 1, 1).data
  return `rgba(${r}, ${g}, ${b}, ${((a / 255) * alpha).toFixed(3)})`
}

/** Terminal palette follows the (always dark) log console tokens + the theme accent. */
function terminalTheme(): ITheme {
  return {
    background: resolveColor('var(--log-bg)'),
    foreground: resolveColor('var(--log-fg)'),
    cursor: resolveColor('var(--log-accent)'),
    cursorAccent: resolveColor('var(--log-bg)'),
    selectionBackground: resolveColor('var(--log-accent)', 0.32),
  }
}

/** Mounts an xterm view attached to an existing main-process PTY session. */
export function TerminalView({ sessionId, onExit }: { sessionId: string; onExit: (code: number) => void }) {
  const hostRef = useRef<HTMLDivElement>(null)

  useEffect(() => {
    const host = hostRef.current
    if (!host) return

    const term = new XTerm({
      fontFamily: '"Cascadia Mono", Consolas, monospace',
      fontSize: 13,
      cursorBlink: true,
      theme: terminalTheme(),
      scrollback: 4000,
    })
    const fit = new FitAddon()
    term.loadAddon(fit)
    term.open(host)
    fit.fit()

    // replay scrollback kept in main, then live-stream
    let disposed = false
    api.termGetBuffer(sessionId).then((buf) => {
      if (!disposed && buf) term.write(buf)
    })

    const unData = api.onTermData((id, data) => {
      if (id === sessionId) term.write(data)
    })
    const unExit = api.onTermExit((id, code) => {
      if (id === sessionId) {
        term.write(`\r\n\x1b[90m[process exited with code ${code}]\x1b[0m\r\n`)
        onExit(code)
      }
    })

    const onData = term.onData((data) => api.termWrite(sessionId, data))
    const onResize = term.onResize(({ cols, rows }) => api.termResize(sessionId, cols, rows))

    const observer = new ResizeObserver(() => {
      try {
        fit.fit()
      } catch {
        /* container hidden */
      }
    })
    observer.observe(host)

    // initial size sync
    api.termResize(sessionId, term.cols, term.rows)
    term.focus()

    // re-skin live when the theme / mode changes
    const unTheme = subscribeTheme(() => {
      term.options.theme = terminalTheme()
    })

    return () => {
      disposed = true
      unTheme()
      observer.disconnect()
      unData()
      unExit()
      onData.dispose()
      onResize.dispose()
      term.dispose()
    }
  }, [sessionId, onExit])

  return <div ref={hostRef} className="h-full w-full overflow-hidden rounded-lg bg-[var(--log-bg)] p-1.5" />
}
