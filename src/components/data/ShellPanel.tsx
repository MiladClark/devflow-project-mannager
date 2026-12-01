import { lazy, Suspense, useCallback, useState } from 'react'
import { Loader2, RotateCcw, SquareTerminal, X } from 'lucide-react'
import { useData, type ShellTabState } from '../../state/data'
import type { DataSource } from '../../shared/data'
import { Btn } from './ui'
import { openShell, shellName } from './actions'

// xterm lives in its own chunk — only loaded when a shell tab is opened
const TerminalView = lazy(() => import('../Terminal').then((m) => ({ default: m.TerminalView })))

/** Embedded database client shell (psql / mysql / mongosh / redis-cli / sqlite3) in a PTY. */
export function ShellPanel({ tab, src }: { tab: ShellTabState; src: DataSource | undefined }) {
  const [exited, setExited] = useState<number | null>(null)
  const onExit = useCallback((code: number) => setExited(code), [])
  return (
    <div className="flex h-full min-h-0 flex-col gap-2 p-2">
      <div className="flex shrink-0 items-center gap-2 px-1 text-xs text-slate-400">
        <SquareTerminal size={14} className="text-emerald-400" />
        <span className="font-mono text-slate-200">{src ? shellName(src) : 'shell'}</span>
        <span className="text-slate-500">
          {src?.name}
          {tab.database ? ` · ${tab.database}` : ''}
        </span>
        {exited != null && <span className="rounded bg-panel2 px-1.5 py-px text-[11px] text-slate-400">exited ({exited})</span>}
        <span className="flex-1" />
        {exited != null && src && (
          <Btn
            variant="secondary"
            size="xs"
            icon={<RotateCcw size={12} />}
            onClick={() => {
              useData.getState().closeTab(tab.id)
              void openShell(src, tab.database)
            }}
          >
            Reopen
          </Btn>
        )}
        <Btn variant="ghost" size="xs" icon={<X size={12} />} onClick={() => useData.getState().closeTab(tab.id)}>
          Close
        </Btn>
      </div>
      <div className="min-h-0 flex-1">
        <Suspense
          fallback={
            <div className="flex h-full items-center justify-center rounded-lg bg-[var(--log-bg)]">
              <Loader2 size={18} className="animate-spin text-slate-500" />
            </div>
          }
        >
          <TerminalView sessionId={tab.sessionId} onExit={onExit} />
        </Suspense>
      </div>
    </div>
  )
}
