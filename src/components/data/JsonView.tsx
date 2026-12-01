/**
 * Lightweight JSON syntax highlighting (no editor dependency) — used by the
 * cell value viewer and the MongoDB document browser.
 */
import { memo, useMemo, type ReactNode } from 'react'

const TOKEN = /("(?:\\.|[^"\\])*")(\s*:)?|(-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?)|\b(true|false)\b|\b(null)\b|([{}[\],])/g

export function highlightJson(text: string): ReactNode[] {
  const out: ReactNode[] = []
  let last = 0
  let i = 0
  for (const m of text.matchAll(TOKEN)) {
    const at = m.index ?? 0
    if (at > last) out.push(text.slice(last, at))
    if (m[1] && m[2]) {
      out.push(
        <span key={i++} className="tok-key">
          {m[1]}
        </span>,
        <span key={i++} className="tok-punct">
          {m[2]}
        </span>,
      )
    } else if (m[1]) out.push(<span key={i++} className="tok-str">{m[1]}</span>)
    else if (m[3]) out.push(<span key={i++} className="tok-num">{m[3]}</span>)
    else if (m[4]) out.push(<span key={i++} className="tok-bool">{m[4]}</span>)
    else if (m[5]) out.push(<span key={i++} className="tok-null">{m[5]}</span>)
    else if (m[6]) out.push(<span key={i++} className="tok-punct">{m[6]}</span>)
    last = at + m[0].length
  }
  if (last < text.length) out.push(text.slice(last))
  return out
}

/** Pretty, highlighted JSON block. Falls back to plain text when it doesn't parse. */
export const JsonView = memo(function JsonView({ text, className = '', wrap = true }: { text: string; className?: string; wrap?: boolean }) {
  const nodes = useMemo(() => {
    // huge documents: skip highlighting (DOM cost) but stay readable
    if (text.length > 400_000) return [text]
    return highlightJson(text)
  }, [text])
  return (
    <pre className={`font-mono text-[12px] leading-relaxed text-slate-300 select-text ${wrap ? 'break-words whitespace-pre-wrap' : 'whitespace-pre'} ${className}`}>{nodes}</pre>
  )
})
