import { ask, ops, sendTo } from '../asks'
import type { AccountSession } from '../client/session'
import { remoteAllowed } from '../instances'
import type { RemoteInvite } from '../invite'
import { policyOf, searchBlock } from '../policy'
import { hostOf, isHomeHost } from '../qualified'
import { homeHost, serverHost } from '../remote/servers'
import type { RChatState } from '../store_types'
import type { HostStatus } from './status'

export function supportsLookup(s: RChatState, service: 'directory' | 'invites' | 'profiles') {
  const fed = s.instance?.fed
  return (
    !!s.settings.fed &&
    !!s.settings[`fed_${service}`] &&
    Array.isArray(fed?.majors) &&
    fed.majors.includes(1) &&
    Array.isArray(fed.features) &&
    fed.features.includes(service)
  )
}

export const directoryEnabled = (s: RChatState) =>
  !!(s.me || s.guest) &&
  supportsLookup(s, 'directory') &&
  policyOf(s)?.values.fed_directory !== false &&
  !searchBlock(s)

export function directoryHost(account: AccountSession, raw: string) {
  const host = serverHost(raw)
  if (
    !host ||
    isHomeHost(host, homeHost(account.store.getState())) ||
    isHomeHost(host, account.conn.host) ||
    !remoteAllowed('https://' + host, account.conn.origin)
  )
    return null
  return host
}

// Invite codes do not identify a server until resolved at their own site.
// A click approves this link only, even when several links name one server.
export function viaHome(
  invite: RemoteInvite,
  status: HostStatus | null,
  enabled: boolean,
  home: string
) {
  return (
    enabled &&
    !!invite.server &&
    !invite.code &&
    invite.origin.startsWith('https://') &&
    remoteAllowed(invite.origin, home) &&
    status?.host === hostOf(invite.origin) &&
    status?.reachable === true &&
    status.services.invites === true
  )
}

export const inviteArgs = (host: string, server: string, password: string | null) => ({
  path: { host, server },
  headers: password ? { 'X-Invite-Password': encodeURIComponent(password) } : undefined,
})

export type Picture =
  { username: string; host: string } | { server: string; host: string; password: string | null }

// Only the account's own instance serves these images, including protected
// icons. The requesting component owns and revokes any resulting object URL.
export async function remotePicture(
  account: AccountSession,
  picture: Picture,
  signal: AbortSignal
) {
  const request =
    'server' in picture
      ? ask.call(ops.fed_icon, {
          ...inviteArgs(picture.host, picture.server, picture.password),
          signal,
        })
      : ask.call(ops.fed_avatar, { path: picture, signal })
  const response = await sendTo(account, request)
  const blob = await response.blob()
  return blob.size <= 256 * 1024 && /^image\/(png|gif|jpeg|webp)$/.test(blob.type) ? blob : null
}
