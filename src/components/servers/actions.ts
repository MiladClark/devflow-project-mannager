import { api } from '../../lib/ipc'
import { notify } from '../../state/notifications'
import { confirmAction } from '../../state/confirm'
import { errText, useRemote } from '../../state/remote'
import type { RemoteHost } from '../../shared/remote'

type Nav = (to: string) => void

/** Point the Containers workspace at this host (connecting first) and go there. */
export async function openDockerOn(host: RemoteHost, navigate: Nav) {
  if (host.dockerAvailable === false) {
    notify('warn', `Docker isn’t available on ${host.name}`, 'DevFlow found no docker CLI / socket on this server.')
    return
  }
  if (await useRemote.getState().setContext(host.id)) navigate('/containers')
}

/** Explorer filtered to the databases living on this host. */
export function showDatabasesOn(host: RemoteHost, navigate: Nav) {
  navigate(`/data?host=${encodeURIComponent(host.id)}`)
}

export async function deleteHost(host: RemoteHost): Promise<boolean> {
  const ok = await confirmAction({
    title: `Remove ${host.name}?`,
    message: `DevFlow forgets this server, its stored ${host.auth === 'password' ? 'password' : 'key passphrase'} and its trusted host key. Nothing on the server itself is changed.`,
    confirmLabel: 'Remove server',
    variant: 'danger',
  })
  if (!ok) return false
  try {
    const st = useRemote.getState()
    if (st.status[host.id]?.state === 'connected') await st.disconnect(host.id)
    const res = await api.remoteDeleteHost(host.id)
    if (!res.ok) {
      notify('error', `Could not remove ${host.name}`, res.error)
      return false
    }
    await st.load()
    notify('info', `${host.name} removed`)
    return true
  } catch (e) {
    notify('error', `Could not remove ${host.name}`, errText(e))
    return false
  }
}
