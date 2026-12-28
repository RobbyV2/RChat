// Feed sources use an existing membership and the account's ordinary channel
// details. Reading the feed must never start a visit or request staff access.
import { apiBaseOf, signedInAs } from '../asks'
import { allowsAccountOrigin } from '../client/hosted_policy'
import type { AccountSession } from '../client/session'
import { currentServer } from '../current_server'
import { setupRequired } from '../identity/protections'
import { hasBit } from '../perms'
import { ChannelPermBit, type Channel } from '../types'
import { channelTarget } from '../viewing'

export function canReadChannels(account: AccountSession): boolean {
  const state = account.store.getState()
  return (
    account.mode === 'shown' &&
    account.socketAllowed &&
    !!state.me &&
    !state.guest &&
    !state.authExpired &&
    !state.signedOut &&
    !state.streamer &&
    !state.policyPending &&
    !setupRequired(state.me) &&
    allowsAccountOrigin(account.conn.origin) &&
    signedInAs(account, state.token)
  )
}

function joined(account: AccountSession, server: string) {
  return (
    canReadChannels(account) &&
    account.store.getState().me?.servers.find(row => row.name === server)
  )
}

function readable(account: AccountSession, server: string) {
  const state = account.store.getState()
  const member = joined(account, server)
  const detail = currentServer(state, server)
  if (
    !member ||
    !state.me ||
    !detail ||
    detail.name !== server ||
    (detail.gate && detail.gate.state !== 'in')
  )
    return null
  const { me, staffOpen, staffAsk, staffShut } = state
  const accepts = (channel: Channel) => {
    const { id, my_perms: mask } = channel
    if (
      channel.kind !== 'text' ||
      !Number.isSafeInteger(id) ||
      id <= 0 ||
      channel.sensitive ||
      mask == null ||
      !hasBit(mask, ChannelPermBit.ViewChannels) ||
      !hasBit(mask, ChannelPermBit.ReadHistory) ||
      staffOpen.includes(id) ||
      staffAsk === id ||
      (staffShut?.kind === 'channel' && staffShut.channelId === id) ||
      (me.is_site_admin && !member.is_admin && channel.restrict_view)
    )
      return false
    const target = channelTarget(me.username, 'instance', server, channel, account.conn)
    return !account.viewing.needsWarning(target) && !!account.viewing.canView(target)
  }
  return { channels: detail.channels, accepts }
}

export function eligibleChannel(
  account: AccountSession,
  source: { server: string; channel: number }
): Channel | null {
  const list = readable(account, source.server)
  const channel = list?.channels.find(c => c.id === source.channel)
  return list && channel && list.accepts(channel) ? channel : null
}

export async function loadChannels(
  account: AccountSession,
  server: string,
  signal: AbortSignal
): Promise<Channel[]> {
  const state = account.store.getState()
  if (signal.aborted || !joined(account, server)) return []
  const session = account.lifetime.sessionMark()
  const origin = account.conn.origin
  const base = apiBaseOf(account)
  const detail = currentServer(state, server)
  const refresh =
    (state.wsStatus !== 'green' && state.channelLabelEpoch > 0) ||
    detail?.channels.some(c => c.kind === 'text' && c.my_perms == null)

  // Discovery is shared with other views. Cancel this wait without cancelling
  // a concurrent request for the same account and server.
  const stop = AbortSignal.any([signal, session])
  const cancelled = Promise.withResolvers<void>()
  const abort = () => cancelled.resolve()
  stop.addEventListener('abort', abort, { once: true })
  try {
    await Promise.race([state.discoverChannels(server, refresh), cancelled.promise])
  } finally {
    stop.removeEventListener('abort', abort)
  }
  const now = account.store.getState()
  if (
    stop.aborted ||
    origin !== account.conn.origin ||
    base !== apiBaseOf(account) ||
    now.token !== state.token ||
    now.me?.username !== state.me?.username
  )
    return []
  const list = readable(account, server)
  return list?.channels.filter(list.accepts) ?? []
}
