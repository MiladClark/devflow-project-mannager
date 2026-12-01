import { useEffect, useRef, useState } from 'react'
import { CircleHelp, CheckCircle2, AlertTriangle, Lightbulb } from 'lucide-react'
import { hints } from '../lib/hints'
import { FloatingPortal, useAnchoredStyle } from './Floating'

export function HintPopover({ hintKey }: { hintKey: string }) {
  const [open, setOpen] = useState(false)
  const ref = useRef<HTMLDivElement>(null)
  const panelRef = useRef<HTMLDivElement>(null)
  const panelStyle = useAnchoredStyle(ref, open, { placement: 'bottom-end', offset: 6, zIndex: 65 })
  const hint = hints[hintKey]

  useEffect(() => {
    if (!open) return
    const onDown = (e: MouseEvent) => {
      const t = e.target as Node
      if (ref.current?.contains(t) || panelRef.current?.contains(t)) return
      setOpen(false)
    }
    const onKey = (e: KeyboardEvent) => e.key === 'Escape' && setOpen(false)
    document.addEventListener('mousedown', onDown)
    document.addEventListener('keydown', onKey)
    return () => {
      document.removeEventListener('mousedown', onDown)
      document.removeEventListener('keydown', onKey)
    }
  }, [open])

  if (!hint) return null

  return (
    <div ref={ref} className="relative inline-flex">
      <button
        type="button"
        title={`About ${hint.title}`}
        onClick={(e) => {
          e.stopPropagation()
          setOpen(!open)
        }}
        className={`rounded-full p-0.5 transition-colors ${open ? 'text-accent' : 'text-slate-500 hover:text-accent'}`}
      >
        <CircleHelp size={15} />
      </button>

      {open && (
        <FloatingPortal>
        <div
          ref={panelRef}
          style={panelStyle}
          onClick={(e) => e.stopPropagation()}
          className="app-frost-popover animate-pop-in w-80 cursor-default rounded-2xl border border-edge p-4 text-left shadow-2xl"
        >
          <p className="mb-3 text-sm font-bold text-white">{hint.title}</p>

          <p className="mb-1 flex items-center gap-1.5 text-xs font-semibold text-emerald-400">
            <CheckCircle2 size={13} /> Use cases
          </p>
          <ul className="mb-3 list-disc pl-5 text-xs leading-5 text-slate-300">
            {hint.useCases.map((u, i) => (
              <li key={i}>{u}</li>
            ))}
          </ul>

          <p className="mb-1 flex items-center gap-1.5 text-xs font-semibold text-amber-400">
            <AlertTriangle size={13} /> Limitations
          </p>
          <ul className="mb-3 list-disc pl-5 text-xs leading-5 text-slate-300">
            {hint.limitations.map((l, i) => (
              <li key={i}>{l}</li>
            ))}
          </ul>

          <p className="mb-1 flex items-center gap-1.5 text-xs font-semibold text-accent">
            <Lightbulb size={13} /> Recommendation
          </p>
          <p className="text-xs leading-5 text-slate-300">{hint.recommendation}</p>
        </div>
        </FloatingPortal>
      )}
    </div>
  )
}
