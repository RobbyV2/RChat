import type { AccountSession } from '../client/session'
import { accountUsername, hostOf, parseQualified, privateHost } from '../qualified'
import { serverHost } from '../remote/servers'
import type { RChatState } from '../store_types'
import type { InstalledApp } from './installed'
import { recordViewer } from './record_tools'

export type RemoteTarget = { origin: string; app: number }

export function remoteViewer(s: RChatState) {
  if (
    !s.me?.username ||
    s.guest ||
    s.signedOut ||
    s.authExpired ||
    s.streamer ||
    !s.settings.workspace_apps ||
    !s.settings.apps_remote ||
    !s.settings.fed
  )
    return null
  return s.me.username
}

export function remoteOwner(s: RChatState, app: InstalledApp, now: number) {
  // Even while federation is off the owner must be able to clear grants.
  const viewer = recordViewer(s, app, now)
  if (!viewer || app.dm != null || s.signedOut || s.authExpired || s.streamer) return null
  const summary = s.me?.servers.find(server => server.name === app.server)
  const detail = s.servers[app.server]
  if (detail && detail.creator !== viewer) return null
  return (summary?.creator ?? detail?.creator) === viewer ? viewer : null
}

export function localHost(account: AccountSession) {
  const state = account.store.getState()
  return hostOf(state.instance?.public_url ?? '') || state.instanceHost || account.conn.host
}

// Require an exact federation origin, not a URL that merely starts with one.
// The only request made with it is a JSON request to this account's own API.
function checkOrigin(origin: string, local: string) {
  const host = origin.startsWith('https://') ? serverHost(origin.slice(8)) : null
  if (
    !host ||
    origin !== 'https://' + host ||
    privateHost(host.split(':')[0]) ||
    host === serverHost(local)
  )
    throw new Error('Enter another instance’s HTTPS origin, without a path.')
}

export function remoteTarget(origin: string, id: string, local: string): RemoteTarget {
  checkOrigin(origin, local)
  const app = Number(id)
  if (!/^[1-9]\d*$/.test(id) || !Number.isSafeInteger(app))
    throw new Error('Enter the exact installation number.')
  return { origin, app }
}

export function remoteMember(address: string, local: string) {
  const { name, host } = parseQualified(address)
  if (
    !host ||
    !accountUsername(name) ||
    accountUsername(name) !== name ||
    /[\p{Cc}\p{Cf}\p{Co}\p{Cn}\p{Zl}\p{Zp}\p{Default_Ignorable_Code_Point}\u2800]/u.test(name) ||
    address !== name + '@' + host ||
    new TextEncoder().encode(address).length > 255
  )
    throw new Error('Enter a complete member address such as alice@chat.example.')
  checkOrigin('https://' + host, local)
  return address
}

// Capture the account and its session once. Even a transport that ignores
// cancellation cannot publish an answer after a switch or revoked gate.
export function remoteScope(account: AccountSession, app?: InstalledApp) {
  const session = account.lifetime.sessionMark()
  const local = localHost(account)
  const origin = account.conn.origin
  const connection = account.conn
  const { token } = account.store.getState()
  const current = () =>
    app
      ? remoteOwner(account.store.getState(), app, account.time.now())
      : remoteViewer(account.store.getState())
  const viewer = current()
  const revision = app?.revision
  const appId = app?.id
  const server = app?.server
  const allowed = () =>
    !!viewer &&
    !session.aborted &&
    account.mode === 'shown' &&
    account.lifetime.sessionMark() === session &&
    account.conn.origin === origin &&
    account.conn === connection &&
    account.store.getState().token === token &&
    viewer === current() &&
    localHost(account) === local &&
    revision === app?.revision &&
    appId === app?.id &&
    server === app?.server
  const guard = (signal: AbortSignal) => {
    signal.throwIfAborted()
    if (!allowed()) throw new Error('This app session is no longer available.')
  }
  const watch = (close: () => void) => {
    const check = () => {
      if (!allowed()) close()
    }
    session.addEventListener('abort', close)
    const stop = account.store.subscribe(check)
    check()
    return () => {
      session.removeEventListener('abort', close)
      stop()
    }
  }
  return { viewer, local, session, guard, allowed, watch }
}
