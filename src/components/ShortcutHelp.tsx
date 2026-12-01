import { useEffect } from 'react'
import { X, Keyboard } from 'lucide-react'
import { PAGES, pageTitle } from '../lib/nav'

const GENERAL: [string, string][] = [
  ['/', 'Focus search bar'],
  ['Ctrl + K', 'Open command palette'],
  ['Ctrl + Shift + P', 'Open command palette'],
  ['Ctrl + /', 'Show this shortcut list'],
  ['Ctrl + ,', 'Open settings'],
  ['Esc', 'Close dialogs'],
]

export function ShortcutHelp({ open, onClose }: { open: boolean; onClose: () => void }) {
  useEffect(() => {
    if (!open) return
    const onKey = (e: KeyboardEvent) => e.key === 'Escape' && onClose()
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [open, onClose])
  if (!open) return null
  return (
    <div className="fixed inset-0 z-[90] flex items-center justify-center p-4" role="presentation">
      <div className="app-scrim absolute inset-0" onMouseDown={() => onClose()} aria-hidden />
      <div role="dialog" aria-modal="true" aria-label="Keyboard shortcuts" className="app-frost-popover app-dialog animate-scale-in relative w-full max-w-md rounded-2xl border border-edge p-5 shadow-2xl">
        <div className="mb-4 flex items-center justify-between">
          <h3 className="flex items-center gap-2 font-semibold text-white">
            <Keyboard size={16} className="text-accent" /> Keyboard Shortcuts
          </h3>
          <button onClick={onClose} className="text-slate-500 hover:text-slate-300">
            <X size={16} />
          </button>
        </div>
        <div className="flex flex-col gap-1.5">
          {GENERAL.map(([keys, desc]) => (
            <div key={keys} className="flex items-center justify-between text-sm">
              <span className="text-slate-400">{desc}</span>
              <kbd className="rounded-md border border-edge bg-bg px-2 py-0.5 font-mono text-xs text-slate-300">{keys}</kbd>
            </div>
          ))}
          <div className="my-2 border-t border-edge" />
          {PAGES.slice(0, 9).map((p, i) => (
            <div key={p.to} className="flex items-center justify-between text-sm">
              <span className="text-slate-400">Go to {pageTitle(p)}</span>
              <kbd className="rounded-md border border-edge bg-bg px-2 py-0.5 font-mono text-xs text-slate-300">
                Ctrl + {i + 1}
              </kbd>
            </div>
          ))}
        </div>
      </div>
    </div>
  )
}
