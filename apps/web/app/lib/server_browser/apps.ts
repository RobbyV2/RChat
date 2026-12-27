import { installedApps } from '../apps/client'
import type { InstalledApp } from '../apps/installed'
import { currentServer } from '../current_server'
import { fromRequest, type LoadSource } from '../load'
import type { HostedServer } from '../place/place'
import { connected } from './offline'

export interface AppTile {
  id: number
  title: string
}
export type AppTiles = LoadSource<AppTile[]>

export function tilesFor(apps: readonly InstalledApp[], server: string): AppTile[] {
  return apps.flatMap(app =>
    app.server === server &&
    app.dm == null &&
    app.state === 'on' &&
    Number.isSafeInteger(app.id) &&
    app.id > 0
      ? [{ id: app.id, title: app.definition.name }]
      : []
  )
}

export function appsAllowed(place: HostedServer) {
  const s = place.account.store.getState()
  const detail = currentServer(s, place.server)
  return (
    s.settings.workspace_apps === true &&
    !s.guest &&
    !s.signedOut &&
    !s.authExpired &&
    !s.streamer &&
    !!s.me?.servers.some(item => item.name === place.server) &&
    !!detail &&
    !detail.seal?.on
  )
}

// Resolve installation names only through the current viewer's authorized
// workspace list. The saved layout carries no app fields, records or secrets.
const available = new WeakMap<HostedServer, { current(): boolean; list: AppTiles }>()
export function appTiles(place: HostedServer): AppTiles | undefined {
  if (!connected() || !appsAllowed(place)) return
  const old = available.get(place)
  if (old?.current()) return old.list
  const { account, server } = place
  const session = account.lifetime.sessionMark()
  const state = account.store.getState()
  const username = state.me?.username
  const token = state.token
  const revision = state.applicationsRevision
  const roles = state.servers[server]?.my_role_ids
  const perms = state.servers[server]?.my_perms
  const membership = state.me?.servers.find(s => s.name === server)
  const current = () => {
    const s = account.store.getState()
    return (
      !session.aborted &&
      s.token === token &&
      s.applicationsRevision === revision &&
      roles === s.servers[server]?.my_role_ids &&
      perms === s.servers[server]?.my_perms &&
      s.me?.username === username &&
      membership === s.me?.servers.find(v => v.name === server) &&
      appsAllowed(place)
    )
  }
  const list = fromRequest<AppTile[]>(account.time, async signal => {
    if (!current() || !connected()) return []
    const result = await installedApps(account, server, AbortSignal.any([signal, session]))
    return current() ? tilesFor(result.apps, server) : []
  })
  available.set(place, { current, list })
  return list
}
