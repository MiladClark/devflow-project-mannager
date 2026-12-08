import { useCallback, useEffect, useRef, useState } from 'react'
import { Plus, X, TerminalSquare, Loader2, ChevronDown } from 'lucide-react'
import { api, isElectron } from '../lib/ipc'
import { useEntitlements } from '../lib/entitlements'
import { UpgradePrompt } from './UpgradePrompt'
import { TerminalView } from './Terminal'
import type { TermSessionInfo, TermShell } from '../shared/types'

const SHELL_LABEL: Record<TermShell, string> = {
  pwsh: 'PowerShell 7',
  powershell: 'PowerShell',
  gitbash: 'Git Bash',
  cmd: 'CMD',
  zsh: 'zsh',
  bash: 'bash',
  sh: 'sh',
}

export function TerminalTabs({
  projectId,
  cwd,
  pendingCommand,
  onCommandConsumed,
}: {
  projectId: string
  cwd: string
  pendingCommand?: string | null
  onCommandConsumed?: () => void
}) {
  const [sessions, setSessions] = useState<TermSessionInfo[]>([])
  const [active, setActive] = useState('')
  const [shells, setShells] = useState<TermShell[]>([])
  const [shellMenu, setShellMenu] = useState(false)
  const [creating, setCreating] = useState(false)
  const [error, setError] = useState('')
  const menuRef = useRef<HTMLDivElement>(null)
  const entitlements = useEntitlements()

  const refresh = useCallback(async () => {
    const list = await api.termList(projectId)
    setSessions(list)
    setActive((cur) => (list.some((s) => s.sessionId === cur) ? cur : (list[0]?.sessionId ?? '')))
    return list
  }, [projectId])

  useEffect(() => {
    void refresh()
    void api.termShells().then(setShells)
  }, [refresh])

  // Close shell menu on outside click or Escape
  useEffect(() => {
    if (!shellMenu) return
    const onDown = (e: MouseEvent) => {
      if (menuRef.current && !menuRef.current.contains(e.target as Node)) setShellMenu(false)
    }
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setShellMenu(false)
    }
    document.addEventListener('mousedown', onDown)
    document.addEventListener('keydown', onKey)
    return () => {
      document.removeEventListener('mousedown', onDown)
      document.removeEventListener('keydown', onKey)
    }
  }, [shellMenu])

  const create = useCallback(
    async (shell: TermShell) => {
      setShellMenu(false)
      setCreating(true)
      setError('')
      const res = await api.termCreate({ projectId, cwd, shell, cols: 100, rows: 28 })
      setCreating(false)
      if (res.ok && res.sessionId) {
        await refresh()
        setActive(res.sessionId)
        return res.sessionId
      } else if (res.error === 'free_limit') {
        setError('free_limit')
      } else {
        setError(res.error ?? 'Could not start terminal')
      }
      return null
    },
    [projectId, cwd, refresh],
  )

  // Execute a command forwarded from Scripts tab (reuse active session or open default shell)
  useEffect(() => {
    if (!pendingCommand || !isElectron) return
    let cancelled = false
    void (async () => {
      const list = await refresh()
      let sid: string | null = list.find((s) => s.sessionId === active)?.sessionId ?? (list.length > 0 ? list[0].sessionId : null)
      let newlyCreated = false
      if (!sid) {
        const defaultShell = shells[0] ?? 'powershell'
        sid = await create(defaultShell)
        newlyCreated = !!sid
      }
      if (!cancelled && sid) {
        if (newlyCreated) await new Promise((r) => setTimeout(r, 450))
        api.termWrite(sid, `${pendingCommand}\r`)
      }
      if (!cancelled) onCommandConsumed?.()
    })()
    return () => {
      cancelled = true
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [pendingCommand])

  async function close(sessionId: string) {
    await api.termDispose(sessionId)
    await refresh()
  }

  const onExit = useCallback(() => {
    void refresh()
  }, [refresh])

  if (!isElectron) {
    return (
      <div className="rounded-xl border border-dashed border-edge p-8 text-sm text-slate-500">
        The integrated terminal is only available in the desktop app.
      </div>
    )
  }

  const defaultShell = shells[0] ?? 'powershell'

  return (
    <div className="flex h-[30rem] flex-col gap-2">
      <div className="flex items-center gap-1">
        {sessions.map((s) => (
          <div
            key={s.sessionId}
            className={`flex items-center gap-1.5 rounded-t-lg border border-b-0 px-3 py-1.5 text-xs ${
              active === s.sessionId
                ? 'border-edge bg-panel text-white'
                : 'border-transparent text-slate-500 hover:text-slate-300'
            }`}
          >
            <button onClick={() => setActive(s.sessionId)} className="flex items-center gap-1.5">
              <TerminalSquare size={12} /> {SHELL_LABEL[s.shell]}
            </button>
            <button onClick={() => void close(s.sessionId)} className="text-slate-600 hover:text-rose-400">
              <X size={12} />
            </button>
          </div>
        ))}
        <div ref={menuRef} className="relative">
          <button
            onClick={() => setShellMenu(!shellMenu)}
            disabled={creating}
            className="flex items-center gap-1 rounded-lg border border-edge px-2.5 py-1.5 text-xs text-slate-300 hover:border-accent/50 disabled:opacity-40"
          >
            {creating ? <Loader2 size={12} className="animate-spin" /> : <Plus size={12} />} New
            <ChevronDown size={11} />
          </button>
          {shellMenu && (
            <div className="app-frost-popover animate-pop-in absolute top-8 left-0 z-20 w-40 rounded-xl border border-edge p-1 shadow-xl">
              {shells.map((sh) => (
                <button
                  key={sh}
                  onClick={() => void create(sh)}
                  className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-xs text-slate-300 hover:bg-accent/10 hover:text-white"
                >
                  <TerminalSquare size={12} /> {SHELL_LABEL[sh]}
                </button>
              ))}
            </div>
          )}
        </div>
      </div>

      {error === 'free_limit' ? (
        <UpgradePrompt message="The Free plan includes one terminal session at a time. Upgrade to Pro for unlimited sessions." />
      ) : error ? (
        <p className="rounded-lg border border-rose-500/40 bg-rose-500/10 px-3 py-2 text-sm text-rose-300">{error}</p>
      ) : null}

      <div className="min-h-0 flex-1">
        {active ? (
          <TerminalView key={active} sessionId={active} onExit={onExit} />
        ) : (
          <div className="flex h-full flex-col items-center justify-center gap-3 rounded-lg border border-dashed border-edge text-sm text-slate-500">
            {entitlements.loaded && (
              <>
                <span>
                  No terminal session. Open {SHELL_LABEL[defaultShell]} in the project folder.
                </span>
                <button
                  type="button"
                  disabled={creating}
                  onClick={() => void create(defaultShell)}
                  className="inline-flex items-center gap-1.5 rounded-lg border border-edge px-3.5 py-1.5 text-xs font-medium text-slate-200 hover:border-accent/50 disabled:opacity-40"
                >
                  {creating ? <Loader2 size={12} className="animate-spin" /> : <TerminalSquare size={12} />}
                  Open {SHELL_LABEL[defaultShell]}
                </button>
              </>
            )}
          </div>
        )}
      </div>
    </div>
  )
}
