import { Link } from 'react-router-dom'
import { ArrowDownToLine, FileCode2, FolderKanban, Layers, Loader2, Play, RefreshCw, RotateCcw, Square } from 'lucide-react'
import { useApp } from '../../state/store'
import { useDocker } from '../../state/docker'
import { EmptyState } from '../network/NetUi'
import { Btn, Chip, CopyButton, ErrorBox } from '../data/ui'
import { ContainerTile, HealthBadge, StateBadge, runComposeAction } from './bits'

export function ComposeTab() {
  const projects = useApp((s) => s.projects)
  const compose = useDocker((s) => s.compose)
  const containers = useDocker((s) => s.containers)
  const loaded = useDocker((s) => s.loaded.compose)
  const error = useDocker((s) => s.errors.compose)
  const busy = useDocker((s) => s.busy)
  const refresh = useDocker((s) => s.refresh)

  if (error && !compose.length)
    return (
      <ErrorBox
        title="Couldn’t list compose projects"
        detail={error}
        action={
          <Btn size="sm" icon={<RefreshCw size={13} />} onClick={() => void refresh(['compose'])}>
            Try again
          </Btn>
        }
      />
    )

  if (!loaded)
    return (
      <div className="grid gap-4 xl:grid-cols-2">
        {Array.from({ length: 2 }, (_, i) => (
          <div key={i} className="skeleton h-56 rounded-xl" />
        ))}
      </div>
    )

  if (!compose.length)
    return (
      <EmptyState icon={<Layers size={20} />} title="No compose projects">
        Run <span className="font-mono">docker compose up</span> in a project folder — DevFlow picks up the project, its services and the DevFlow project it belongs to.
      </EmptyState>
    )

  return (
    <div className="grid gap-4 xl:grid-cols-2">
      {compose.map((p) => {
        const list = containers.filter((c) => c.composeProject === p.name).sort((a, b) => (a.composeService ?? a.name).localeCompare(b.composeService ?? b.name))
        const running = list.filter((c) => c.state === 'running').length
        const devflow = p.projectId ? projects.find((x) => x.id === p.projectId) : null
        const isBusy = !!busy[`compose:${p.name}`]
        const allUp = list.length > 0 && running === list.length
        const down = list.length === 0
        return (
          <section key={p.name} className="flex flex-col rounded-xl border border-edge bg-panel">
            <header className="flex flex-wrap items-start gap-3 border-b border-edge px-4 py-3.5">
              <span className="flex h-9 w-9 shrink-0 items-center justify-center rounded-lg bg-accent/10 text-accent">
                <Layers size={17} />
              </span>
              <div className="min-w-0 flex-1">
                <div className="flex flex-wrap items-center gap-2">
                  <h3 className="text-[15px] font-semibold text-white">{p.name}</h3>
                  {down ? (
                    <Chip>down</Chip>
                  ) : allUp ? (
                    <Chip tone="emerald">
                      <span className="net-pulse !h-1.5 !w-1.5" /> {running}/{list.length} running
                    </Chip>
                  ) : (
                    <Chip tone={running ? 'amber' : 'neutral'}>
                      {running}/{list.length} running
                    </Chip>
                  )}
                  {devflow && (
                    <Link
                      to={`/projects/${devflow.id}`}
                      className="net-chip border-emerald-500/25 bg-emerald-500/10 text-emerald-400 hover:border-emerald-500/50"
                      title={`Open the DevFlow project ${devflow.name}`}
                    >
                      <FolderKanban size={11} /> {devflow.name}
                    </Link>
                  )}
                </div>
                {p.status && <p className="mt-0.5 font-mono text-[11px] text-slate-500">{p.status}</p>}
              </div>
              <div className="flex shrink-0 items-center gap-1">
                {isBusy && <Loader2 size={14} className="mr-1 animate-spin text-slate-500" />}
                <Btn size="sm" variant={allUp ? 'secondary' : 'primary'} icon={<Play size={13} />} disabled={isBusy} onClick={() => void runComposeAction(p.name, 'up')}>
                  Up
                </Btn>
                <Btn size="sm" variant="ghost" icon={<RotateCcw size={13} />} disabled={isBusy || down} onClick={() => void runComposeAction(p.name, 'restart')}>
                  Restart
                </Btn>
                <Btn size="sm" variant="ghost" icon={<Square size={12} />} disabled={isBusy || running === 0} onClick={() => void runComposeAction(p.name, 'stop')}>
                  Stop
                </Btn>
                <Btn size="sm" variant="danger-soft" icon={<ArrowDownToLine size={13} />} disabled={isBusy || down} onClick={() => void runComposeAction(p.name, 'down')}>
                  Down
                </Btn>
              </div>
            </header>
            <div className="flex flex-col gap-1.5 border-b border-edge px-4 py-2.5">
              {p.configFiles.map((f) => (
                <div key={f} className="flex min-w-0 items-center gap-2 text-xs">
                  <FileCode2 size={13} className="shrink-0 text-slate-500" />
                  <span className="truncate font-mono text-[11.5px] text-slate-400 select-text" title={f}>
                    {f}
                  </span>
                  <CopyButton text={f} label="Copy path" size={12} />
                </div>
              ))}
            </div>
            <div className="flex flex-1 flex-col p-2">
              {list.length === 0 ? (
                <p className="px-2 py-4 text-center text-xs text-slate-500">No containers — run Up to create the project’s services.</p>
              ) : (
                list.map((c) => (
                  <Link
                    key={c.id}
                    to={`/containers/${c.id}`}
                    className="net-row flex items-center gap-3 rounded-lg px-2 py-2 outline-none focus-visible:bg-accent/5"
                  >
                    <ContainerTile c={c} size={26} />
                    <div className="min-w-0 flex-1">
                      <p className="flex items-center gap-1.5 truncate text-[13px] font-medium text-slate-100">
                        {c.composeService ?? c.name}
                        <HealthBadge health={c.health} />
                      </p>
                      <p className="truncate font-mono text-[11px] text-slate-500">
                        {c.name} · {c.image}
                      </p>
                    </div>
                    <StateBadge state={c.state} status={c.status} />
                  </Link>
                ))
              )}
            </div>
          </section>
        )
      })}
    </div>
  )
}
