import { useMemo, useState } from 'react'
import { Link } from 'react-router-dom'
import { Network, RefreshCw, SearchX } from 'lucide-react'
import { useDocker } from '../../state/docker'
import { EmptyState } from '../network/NetUi'
import { Btn, Chip, CopyButton, ErrorBox, SearchInput } from '../data/ui'
import { StateDot, shortId } from './bits'

const COLS = 'grid items-center gap-x-4 grid-cols-[minmax(0,1.4fr)_6rem_5rem_minmax(0,1fr)_minmax(0,1fr)_minmax(0,1.8fr)]'
const BUILTIN: Record<string, string> = {
  bridge: 'Default network for standalone containers',
  host: 'Shares the host’s network stack',
  none: 'No networking',
}

export function NetworksTab() {
  const networks = useDocker((s) => s.networks)
  const containers = useDocker((s) => s.containers)
  const loaded = useDocker((s) => s.loaded.networks)
  const error = useDocker((s) => s.errors.networks)
  const refresh = useDocker((s) => s.refresh)
  const [query, setQuery] = useState('')

  const rows = useMemo(() => {
    const q = query.trim().toLowerCase()
    return networks
      .filter((n) => !q || n.name.toLowerCase().includes(q) || (n.subnet ?? '').includes(q) || n.containers.some((c) => c.toLowerCase().includes(q)))
      .sort((a, b) => Number(!!BUILTIN[a.name]) - Number(!!BUILTIN[b.name]) || b.containers.length - a.containers.length || a.name.localeCompare(b.name))
  }, [networks, query])

  if (error && !networks.length)
    return (
      <ErrorBox
        title="Couldn’t list networks"
        detail={error}
        action={
          <Btn size="sm" icon={<RefreshCw size={13} />} onClick={() => void refresh(['networks'])}>
            Try again
          </Btn>
        }
      />
    )

  const head = 'text-[10.5px] font-semibold tracking-wider text-slate-500 uppercase'
  return (
    <div className="flex flex-col gap-3">
      <div className="flex flex-wrap items-center gap-2.5">
        <SearchInput value={query} onChange={setQuery} placeholder="Search name, subnet or container…" className="w-72" ariaLabel="Search networks" />
        <span className="text-xs text-slate-500 tabular-nums">
          {networks.length} networks · {networks.filter((n) => !BUILTIN[n.name]).length} custom
        </span>
      </div>
      <div className="overflow-x-auto rounded-xl border border-edge bg-panel">
        <div className="min-w-[48rem]">
          <div className={`${COLS} border-b border-edge px-4 py-2.5`}>
            <span className={head}>Name</span>
            <span className={head}>Driver</span>
            <span className={head}>Scope</span>
            <span className={head}>Subnet</span>
            <span className={head}>Gateway</span>
            <span className={head}>Containers</span>
          </div>
          {!loaded ? (
            Array.from({ length: 4 }, (_, i) => (
              <div key={i} className={`${COLS} border-b border-edge/60 px-4 py-3 last:border-0`}>
                <span className="skeleton h-3.5 w-32" />
                <span className="skeleton h-3 w-12" />
                <span className="skeleton h-3 w-10" />
                <span className="skeleton h-3 w-24" />
                <span className="skeleton h-3 w-20" />
                <span className="skeleton h-4 w-40 rounded-full" />
              </div>
            ))
          ) : rows.length === 0 ? (
            <div className="p-6">
              {networks.length === 0 ? (
                <EmptyState icon={<Network size={20} />} title="No networks" />
              ) : (
                <EmptyState icon={<SearchX size={20} />} title="No networks match" action={<Btn size="sm" onClick={() => setQuery('')}>Clear search</Btn>} />
              )}
            </div>
          ) : (
            rows.map((n) => {
              const builtin = BUILTIN[n.name]
              return (
                <div key={n.id} className={`${COLS} net-row border-b border-edge/60 px-4 py-2.5 last:border-0`}>
                  <div className="flex min-w-0 items-center gap-3">
                    <span className={`flex h-8 w-8 shrink-0 items-center justify-center rounded-lg ${builtin ? 'bg-panel2 text-slate-500' : 'bg-accent/10 text-accent'}`}>
                      <Network size={15} />
                    </span>
                    <div className="min-w-0">
                      <p className="flex items-center gap-1.5 truncate text-[13px] font-semibold text-white">
                        {n.name}
                        {builtin && <Chip className="!py-0 !text-[10px]">built-in</Chip>}
                      </p>
                      <p className="truncate text-[11px] text-slate-500" title={n.id}>
                        {builtin ?? <span className="font-mono">{shortId(n.id)}</span>}
                      </p>
                    </div>
                  </div>
                  <span className="text-xs text-slate-300">{n.driver}</span>
                  <span className="text-xs text-slate-400">{n.scope}</span>
                  <span className="flex min-w-0 items-center gap-1 font-mono text-[12px] text-slate-300">
                    {n.subnet ? (
                      <>
                        <span className="truncate">{n.subnet}</span>
                        <CopyButton text={n.subnet} label="Copy subnet" size={11} />
                      </>
                    ) : (
                      <span className="text-slate-500">—</span>
                    )}
                  </span>
                  <span className="truncate font-mono text-[12px] text-slate-400">{n.gateway ?? '—'}</span>
                  <div className="flex min-w-0 flex-wrap gap-1">
                    {n.containers.length ? (
                      n.containers.map((name) => {
                        const c = containers.find((x) => x.name === name)
                        return c ? (
                          <Link key={name} to={`/containers/${c.id}`} className="net-chip border-edge bg-panel2 text-slate-300 hover:border-accent/50 hover:text-white">
                            <StateDot state={c.state} />
                            {name}
                          </Link>
                        ) : (
                          <Chip key={name}>{name}</Chip>
                        )
                      })
                    ) : (
                      <span className="text-xs text-slate-500">No running containers</span>
                    )}
                  </div>
                </div>
              )
            })
          )}
        </div>
      </div>
    </div>
  )
}
