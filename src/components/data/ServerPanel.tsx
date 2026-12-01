import { useCallback, useEffect, useMemo, useState } from 'react'
import { useNavigate } from 'react-router-dom'
import {
  Activity,
  Clock,
  Code2,
  Container,
  Database,
  FolderKanban,
  HardDrive,
  KeyRound,
  Lock,
  Plus,
  RefreshCw,
  ShieldCheck,
  SquareTerminal,
  Trash2,
  Unplug,
  UserPlus,
  Users,
  Eye,
  EyeOff,
  ChevronRight,
} from 'lucide-react'
import { api } from '../../lib/ipc'
import { useApp } from '../../state/store'
import { useHost } from '../../state/remote'
import { errMsg, nodeKey, useData } from '../../state/data'
import { engineMeta, fmtBytes, fmtInt, fmtUptime } from '../../lib/data-format'
import type { DataSource, DbUser, ServerInfo } from '../../shared/data'
import { Switch } from '../Switch'
import { EngineLogo } from './EngineLogo'
import { Btn, Chip, CopyButton, ErrorBox, IconBtn, SectionLabel, UsageBar } from './ui'
import { connectionUri, newQuery, openShell, setReadOnly, shellName, showContainer } from './actions'
import { CreateDatabaseDialog, CreateUserDialog, DropDatabaseDialog } from './AdminDialogs'

const ORIGIN_LABEL: Record<DataSource['origin'], string> = {
  docker: 'Docker container',
  service: 'Windows service',
  connection: 'Saved connection',
  file: 'SQLite file',
  remote: 'Remote server (SSH)',
}

function Stat({ icon, label, value, sub, children }: { icon: React.ReactNode; label: string; value: React.ReactNode; sub?: React.ReactNode; children?: React.ReactNode }) {
  return (
    <div className="rounded-xl border border-edge bg-panel p-4">
      <p className="flex items-center gap-1.5 text-[11px] font-semibold tracking-wider text-slate-500 uppercase">
        {icon}
        {label}
      </p>
      <p className="mt-2 truncate text-xl font-semibold text-white tabular-nums">{value}</p>
      {sub && <p className="mt-0.5 truncate text-xs text-slate-500">{sub}</p>}
      {children}
    </div>
  )
}

export function ServerPanel({ src }: { src: DataSource }) {
  const navigate = useNavigate()
  const projects = useApp((s) => s.projects)
  const conn = useData((s) => s.conn[src.id])
  const dbs = useData((s) => s.dbs[src.id])
  const showSystem = useData((s) => s.showSystem)
  const [info, setInfo] = useState<ServerInfo | null>(null)
  const [infoError, setInfoError] = useState<string | null>(null)
  const [users, setUsers] = useState<DbUser[] | null>(null)
  const [usersError, setUsersError] = useState<string | null>(null)
  const [loading, setLoading] = useState(false)
  const [createDb, setCreateDb] = useState(false)
  const [dropDb, setDropDb] = useState<string | null>(null)
  const [createUser, setCreateUser] = useState(false)
  const meta = engineMeta(src.engine)
  const st = useData.getState

  const load = useCallback(async () => {
    setLoading(true)
    const [i, u] = await Promise.allSettled([api.dataServerInfo(src.id), api.dataUsers(src.id), st().loadDatabases(src.id, true)])
    if (i.status === 'fulfilled') {
      setInfo(i.value)
      setInfoError(null)
    } else setInfoError(errMsg(i.reason))
    if (u.status === 'fulfilled') {
      setUsers(u.value)
      setUsersError(null)
    } else setUsersError(errMsg(u.reason))
    setLoading(false)
  }, [src.id, st])

  useEffect(() => {
    void load()
  }, [load])

  const list = useMemo(() => (dbs?.data ?? []).filter((d) => showSystem || !d.isSystem), [dbs?.data, showSystem])
  const hiddenCount = (dbs?.data?.length ?? 0) - list.length
  const maxSize = Math.max(1, ...list.map((d) => d.sizeBytes ?? 0))
  const conns = info?.connections ?? null
  const maxConns = info?.maxConnections ?? null
  const host = useHost(src.hostId)
  const hostRo = !!host?.readOnly
  const ro = src.readOnly || hostRo
  const roTitle = ro ? (hostRo ? `${host?.name ?? 'The server'} is read-only` : 'This source is read-only in DevFlow') : undefined
  const shortVersion = (info?.version ?? conn?.serverVersion ?? src.version ?? '').split(' on ')[0].replace(/^PostgreSQL\s*/i, '').replace(/-MariaDB.*/, '')

  function reveal(db: string) {
    st().setExpanded(nodeKey.source(src.id), true)
    if (src.engine === 'redis') {
      st().openTab({ kind: 'redis', sourceId: src.id, db: Number(db.replace(/\D/g, '')) || 0 })
      return
    }
    st().setExpanded(nodeKey.db(src.id, db), true)
    void st().loadSchema(src.id, db)
    st().select(nodeKey.db(src.id, db))
    st().setReveal(nodeKey.db(src.id, db))
  }

  return (
    <div className="h-full overflow-y-auto">
      <div className="mx-auto flex max-w-[84rem] flex-col gap-5 p-5 pb-10">
        {/* header */}
        <header className="flex flex-wrap items-start gap-4">
          <EngineLogo engine={src.engine} size={44} />
          <div className="min-w-0 flex-1">
            <h2 className="flex flex-wrap items-center gap-2 text-xl font-bold text-white">
              <span className="truncate">{src.name}</span>
              {ro && (
                <Chip tone="amber" title="Every write is refused by DevFlow">
                  <Lock size={11} /> Read-only
                </Chip>
              )}
              <Chip tone="emerald">
                <span className="net-pulse !h-1.5 !w-1.5" /> Connected{conn?.latencyMs != null ? ` · ${conn.latencyMs} ms` : ''}
              </Chip>
            </h2>
            <p className="mt-1 flex flex-wrap items-center gap-x-2 gap-y-1 text-xs text-slate-500">
              <span>
                {meta.label} {shortVersion}
              </span>
              <span>·</span>
              <span>{ORIGIN_LABEL[src.origin]}</span>
              {src.host && (
                <>
                  <span>·</span>
                  <span className="font-mono">
                    {src.host}
                    {src.port ? `:${src.port}` : ''}
                  </span>
                </>
              )}
              {src.user && (
                <>
                  <span>·</span>
                  <span>
                    as <span className="font-mono text-slate-400">{src.user}</span>
                  </span>
                </>
              )}
            </p>
          </div>
          <div className="flex flex-wrap items-center gap-2">
            {meta.sql && (
              <Btn variant="primary" size="sm" icon={<Code2 size={14} />} onClick={() => void newQuery(src)}>
                New query
              </Btn>
            )}
            <Btn variant="secondary" size="sm" icon={<SquareTerminal size={14} />} onClick={() => void openShell(src, src.database)}>
              {shellName(src)}
            </Btn>
            <label
              className="flex h-8 items-center gap-2 rounded-lg border border-edge px-2.5 text-xs text-slate-300"
              title={hostRo ? `${host?.name ?? 'The server'} is read-only — change it in Servers` : 'Refuse every write from DevFlow (queries, edits, drops)'}
            >
              <Lock size={13} className={ro ? 'text-amber-400' : 'text-slate-500'} />
              Read-only
              <Switch size="sm" checked={ro} disabled={hostRo} onChange={(v) => void setReadOnly(src, v)} ariaLabel="Read-only" />
            </label>
            <IconBtn label="Refresh" onClick={() => void load()} disabled={loading}>
              <RefreshCw size={15} className={loading ? 'animate-spin' : ''} />
            </IconBtn>
            <IconBtn label="Disconnect" onClick={() => void st().disconnect(src.id)}>
              <Unplug size={15} />
            </IconBtn>
          </div>
        </header>

        {infoError && <ErrorBox title="Couldn’t read server information" detail={infoError} />}

        {/* stats */}
        <div className="grid grid-cols-2 gap-3 xl:grid-cols-4">
          <Stat icon={<ShieldCheck size={12} />} label="Version" value={info ? shortVersion || '—' : <span className="skeleton inline-block h-5 w-20" />} sub={info && info.version !== shortVersion ? info.version : meta.label} />
          <Stat icon={<Clock size={12} />} label="Uptime" value={info ? fmtUptime(info.uptimeSecs) : <span className="skeleton inline-block h-5 w-16" />} sub={info?.uptimeSecs != null ? `since ${new Date(Date.now() - info.uptimeSecs * 1000).toLocaleString()}` : src.engine === 'sqlite' ? 'embedded file database' : undefined} />
          <Stat icon={<Activity size={12} />} label="Connections" value={info ? (conns != null ? fmtInt(conns) : '—') : <span className="skeleton inline-block h-5 w-12" />} sub={maxConns != null ? `of ${fmtInt(maxConns)} allowed` : undefined}>
            {conns != null && maxConns ? <UsageBar className="mt-2" value={conns / maxConns} tone={conns / maxConns > 0.85 ? 'rose' : conns / maxConns > 0.6 ? 'amber' : 'accent'} /> : null}
          </Stat>
          <Stat icon={<HardDrive size={12} />} label="Data size" value={info ? fmtBytes(info.dataSizeBytes) : <span className="skeleton inline-block h-5 w-20" />} sub={dbs?.data ? `${list.length} database${list.length === 1 ? '' : 's'}${hiddenCount ? ` · ${hiddenCount} system hidden` : ''}` : undefined} />
        </div>

        <div className="grid gap-5 xl:grid-cols-[minmax(0,1fr)_22rem]">
          {/* databases */}
          <section className="min-w-0 rounded-xl border border-edge bg-panel">
            <div className="flex flex-wrap items-center justify-between gap-2 border-b border-edge px-4 py-3">
              <SectionLabel className="flex items-center gap-1.5">
                <Database size={12} /> {src.engine === 'redis' ? 'Logical databases' : 'Databases'}
              </SectionLabel>
              <div className="flex items-center gap-1.5">
                {hiddenCount > 0 || showSystem ? (
                  <Btn variant="ghost" size="xs" icon={showSystem ? <EyeOff size={12} /> : <Eye size={12} />} onClick={() => st().setShowSystem(!showSystem)}>
                    {showSystem ? 'Hide system' : `Show ${hiddenCount} system`}
                  </Btn>
                ) : null}
                {meta.sql && (
                  <Btn variant="secondary" size="xs" icon={<Plus size={12} />} onClick={() => setCreateDb(true)} disabled={ro} title={roTitle}>
                    New database
                  </Btn>
                )}
              </div>
            </div>
            {dbs?.error ? (
              <ErrorBox className="m-4" title="Couldn’t list databases" detail={dbs.error} />
            ) : !dbs?.data ? (
              <div className="space-y-2 p-4">
                {[0, 1, 2].map((i) => (
                  <div key={i} className="skeleton h-9" />
                ))}
              </div>
            ) : list.length === 0 ? (
              <p className="p-6 text-center text-sm text-slate-500">No databases yet.</p>
            ) : (
              <table className="w-full text-sm">
                <thead>
                  <tr className="border-b border-edge text-left text-[11px] font-semibold tracking-wider text-slate-500 uppercase">
                    <th className="px-4 py-2 font-semibold">Name</th>
                    <th className="w-[30%] px-3 py-2 font-semibold">Size</th>
                    <th className="px-3 py-2 text-right font-semibold">{src.engine === 'redis' ? 'Keys' : src.engine === 'mongodb' ? 'Collections' : 'Objects'}</th>
                    <th className="hidden px-3 py-2 font-semibold lg:table-cell">{src.engine === 'postgres' ? 'Owner' : 'Encoding'}</th>
                    <th className="w-24 px-3 py-2" />
                  </tr>
                </thead>
                <tbody>
                  {list.map((d) => (
                    <tr key={d.name} className="net-row group border-b border-edge/60 last:border-0">
                      <td className="px-4 py-2">
                        <button type="button" onClick={() => reveal(d.name)} className="flex items-center gap-2 font-medium text-slate-200 hover:text-accent">
                          <Database size={13} className="text-slate-500" />
                          {d.name}
                          {d.isSystem && <span className="rounded bg-panel2 px-1.5 text-[10px] font-medium text-slate-500">system</span>}
                        </button>
                      </td>
                      <td className="px-3 py-2">
                        <div className="flex items-center gap-2">
                          <UsageBar value={(d.sizeBytes ?? 0) / maxSize} className="w-full max-w-[9rem]" />
                          <span className="shrink-0 text-xs text-slate-400 tabular-nums">{fmtBytes(d.sizeBytes)}</span>
                        </div>
                      </td>
                      <td className="px-3 py-2 text-right text-xs text-slate-400 tabular-nums">{fmtInt(d.tableCount)}</td>
                      <td className="hidden px-3 py-2 text-xs text-slate-500 lg:table-cell">{src.engine === 'postgres' ? (d.owner ?? '—') : (d.encoding ?? '—')}</td>
                      <td className="px-3 py-1.5">
                        <div className="flex justify-end gap-0.5 opacity-60 group-hover:opacity-100">
                          {meta.sql && (
                            <IconBtn label={`New query on ${d.name}`} size="sm" onClick={() => void newQuery(src, d.name)}>
                              <Code2 size={13} />
                            </IconBtn>
                          )}
                          <IconBtn label={src.engine === 'redis' ? 'Browse keys' : 'Show in tree'} size="sm" onClick={() => reveal(d.name)}>
                            <ChevronRight size={14} />
                          </IconBtn>
                          {meta.sql && (
                            <IconBtn label={ro ? 'Read-only source' : d.isSystem ? 'System database' : `Drop ${d.name}`} size="sm" tone="danger" disabled={ro || d.isSystem} onClick={() => setDropDb(d.name)}>
                              <Trash2 size={13} />
                            </IconBtn>
                          )}
                        </div>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            )}
          </section>

          {/* details */}
          <aside className="flex min-w-0 flex-col gap-5">
            <section className="rounded-xl border border-edge bg-panel p-4">
              <SectionLabel>Connection</SectionLabel>
              <dl className="mt-3 grid grid-cols-[auto_minmax(0,1fr)] gap-x-4 gap-y-2 text-xs">
                {src.engine === 'sqlite' ? (
                  <>
                    <dt className="text-slate-500">File</dt>
                    <dd className="flex min-w-0 items-center gap-1 font-mono text-slate-300">
                      <span className="truncate select-text" title={src.filePath ?? ''}>
                        {src.filePath}
                      </span>
                      <CopyButton text={src.filePath ?? ''} label="Copy path" size={12} />
                    </dd>
                  </>
                ) : (
                  <>
                    <dt className="text-slate-500">URI</dt>
                    <dd className="flex min-w-0 items-center gap-1 font-mono text-slate-300">
                      <span className="truncate select-text">{connectionUri(src)}</span>
                      <CopyButton text={connectionUri(src)} label="Copy URI (no password)" size={12} />
                    </dd>
                    <dt className="text-slate-500">Password</dt>
                    <dd className="text-slate-300">{src.hasPassword ? 'Known (container env / saved)' : 'Not stored'}</dd>
                  </>
                )}
                {src.image && (
                  <>
                    <dt className="text-slate-500">Image</dt>
                    <dd className="truncate font-mono text-slate-300">{src.image}</dd>
                  </>
                )}
                {src.origin === 'docker' && src.containerId && (
                  <>
                    <dt className="text-slate-500">Container</dt>
                    <dd>
                      <button type="button" onClick={() => void showContainer(src, navigate)} className="flex items-center gap-1 text-accent hover:underline">
                        <Container size={12} /> {src.containerName}
                      </button>
                    </dd>
                  </>
                )}
                {src.serviceName && (
                  <>
                    <dt className="text-slate-500">Service</dt>
                    <dd className="text-slate-300">{src.serviceName}</dd>
                  </>
                )}
                {src.projectIds.length > 0 && (
                  <>
                    <dt className="text-slate-500">Projects</dt>
                    <dd className="flex flex-wrap gap-1">
                      {src.projectIds.map((pid) => {
                        const p = projects.find((x) => x.id === pid)
                        return (
                          <button key={pid} type="button" onClick={() => p && navigate(`/projects/${p.id}`)} className="net-chip border-emerald-500/25 bg-emerald-500/10 text-emerald-400 hover:border-emerald-500/50">
                            <FolderKanban size={10} /> {p?.name ?? pid}
                          </button>
                        )
                      })}
                    </dd>
                  </>
                )}
              </dl>
            </section>
            {info && info.details.length > 0 && (
              <section className="rounded-xl border border-edge bg-panel p-4">
                <SectionLabel>Server details</SectionLabel>
                <dl className="mt-3 grid grid-cols-[auto_minmax(0,1fr)] gap-x-4 gap-y-2 text-xs">
                  {info.details.map((d) => (
                    <div key={d.label} className="contents">
                      <dt className="text-slate-500">{d.label}</dt>
                      <dd className="truncate text-right font-mono text-slate-300 select-text" title={d.value}>
                        {d.value}
                      </dd>
                    </div>
                  ))}
                </dl>
              </section>
            )}
          </aside>
        </div>

        {/* users */}
        {src.engine !== 'sqlite' && (
          <section className="rounded-xl border border-edge bg-panel">
            <div className="flex flex-wrap items-center justify-between gap-2 border-b border-edge px-4 py-3">
              <SectionLabel className="flex items-center gap-1.5">
                <Users size={12} /> Users & privileges
              </SectionLabel>
              {meta.sql && (
                <Btn variant="secondary" size="xs" icon={<UserPlus size={12} />} onClick={() => setCreateUser(true)} disabled={ro} title={roTitle}>
                  New user
                </Btn>
              )}
            </div>
            {usersError ? (
              <ErrorBox className="m-4" title="Couldn’t read users (the connected user may lack the privilege)" detail={usersError} />
            ) : !users ? (
              <div className="space-y-2 p-4">
                {[0, 1].map((i) => (
                  <div key={i} className="skeleton h-9" />
                ))}
              </div>
            ) : (
              <table className="w-full text-sm">
                <thead>
                  <tr className="border-b border-edge text-left text-[11px] font-semibold tracking-wider text-slate-500 uppercase">
                    <th className="px-4 py-2 font-semibold">User</th>
                    <th className="px-3 py-2 font-semibold">Flags</th>
                    <th className="px-3 py-2 font-semibold">Roles</th>
                    <th className="px-3 py-2 font-semibold">Privileges</th>
                  </tr>
                </thead>
                <tbody>
                  {users.map((u) => (
                    <tr key={`${u.name}@${u.host ?? ''}`} className="net-row border-b border-edge/60 align-top last:border-0">
                      <td className="px-4 py-2.5">
                        <span className="flex items-center gap-2 font-medium text-slate-200">
                          <KeyRound size={12} className={u.superuser ? 'text-amber-400' : 'text-slate-500'} />
                          <span className="font-mono">{u.name}</span>
                          {u.host && <span className="font-mono text-xs text-slate-500">@{u.host}</span>}
                        </span>
                      </td>
                      <td className="px-3 py-2.5">
                        <div className="flex flex-wrap gap-1">
                          {u.superuser && <Chip tone="amber">superuser</Chip>}
                          {u.canLogin ? <Chip tone="emerald">login</Chip> : <Chip>no login</Chip>}
                        </div>
                      </td>
                      <td className="px-3 py-2.5 text-xs text-slate-400">{u.roles.length ? u.roles.join(', ') : <span className="text-slate-600">—</span>}</td>
                      <td className="px-3 py-2.5">
                        <ul className="space-y-0.5 font-mono text-[11.5px] text-slate-300">
                          {u.privileges.length ? u.privileges.map((p) => <li key={p}>{p}</li>) : <li className="text-slate-600">—</li>}
                        </ul>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            )}
          </section>
        )}
      </div>

      <CreateDatabaseDialog src={src} open={createDb} onClose={() => setCreateDb(false)} onCreated={() => void load()} />
      <DropDatabaseDialog src={src} name={dropDb} onClose={() => setDropDb(null)} onDropped={() => void load()} />
      <CreateUserDialog
        src={src}
        open={createUser}
        onClose={() => setCreateUser(false)}
        onCreated={() =>
          void api
            .dataUsers(src.id)
            .then(setUsers)
            .catch((e) => setUsersError(errMsg(e)))
        }
      />
    </div>
  )
}
