import type { AccountSession } from './client/session'
import { currentServer } from './current_server'
import { setupRequired } from './identity/protections'
import { hasBit } from './perms'
import { channelMask } from './selectors'
import { HostedServer } from './place/place'
import { parseEventFragment } from './room_event_fragment'
import type { RChatState } from './store_types'
import { ChannelPermBit } from './types'

export function canReadEvents(s: RChatState, scheduled = true): boolean {
  return (
    !!s.me &&
    !setupRequired(s.me) &&
    !s.guest &&
    !s.authExpired &&
    !s.signedOut &&
    !s.policyPending &&
    (!scheduled || (!!s.settings.room_events && !s.streamer))
  )
}

export function eventMember(s: RChatState, server: string, scheduled = true) {
  return canReadEvents(s, scheduled)
    ? s.me?.servers.find(member => member.name === server)
    : undefined
}

// Sharing a link or getting an alert never grants staff access.
function destination(s: RChatState, server: string, id: number, scheduled: boolean) {
  const member = eventMember(s, server, scheduled)
  const detail = currentServer(s, server)
  if (
    !member ||
    !detail ||
    detail.name !== server ||
    (detail.gate && detail.gate.state !== 'in') ||
    !Number.isSafeInteger(id) ||
    id <= 0 ||
    s.staffOpen.includes(id) ||
    s.staffAsk === id ||
    (s.staffShut?.kind === 'channel' && s.staffShut.channelId === id)
  )
    return undefined
  const channel = detail.channels.find(c => c.id === id)
  if (
    !channel ||
    (channel.kind !== 'voice' && (!scheduled || channel.kind !== 'text' || channel.sensitive)) ||
    (channel.restrict_view && s.me?.is_site_admin && !member.is_admin) ||
    (channel.my_perms == null && channel.restrict_view) ||
    // Older voice schedules predate explicit per-channel masks. Text
    // channels use the effective viewer mask, including unruled channels.
    ((channel.kind === 'text' || channel.my_perms != null) &&
      !hasBit(channelMask(s, server, id), ChannelPermBit.ViewChannels))
  )
    return undefined
  return channel
}

// The standard channel opener can ask for consent. A preview cannot.
export function hostedEventChannel(
  account: AccountSession,
  server: string,
  id: number,
  scheduled = true
) {
  const s = account.store.getState()
  const channel = destination(s, server, id, scheduled)
  if (!channel) return undefined
  const target = account.viewing.instanceTarget(s, server, id)
  return target && account.viewing.canView(target) ? channel : undefined
}

// Voice rooms need no initial history request, so their view can be ready
// before the independently fetched account policy and instance settings.
export function restoreEventFragment(
  account: AccountSession,
  server: string,
  channelId: number,
  hash: string,
  current: () => boolean
) {
  if (!parseEventFragment(hash)) return
  const { store } = account
  const mark = account.lifetime.sessionMark()
  const origin = account.conn.origin
  const username = store.getState().me?.username
  const valid = (s: RChatState) =>
    current() &&
    !mark.aborted &&
    account.conn.origin === origin &&
    !!username &&
    s.me?.username === username &&
    !s.streamer &&
    !s.authExpired &&
    !s.signedOut &&
    !s.guest &&
    !s.activeDialog &&
    s.view?.kind === 'channel' &&
    s.view.server === server &&
    s.view.channelId === channelId
  const state = store.getState()
  if (!valid(state)) return
  if (state.settingsLoaded && !state.policyPending)
    return openEventFragment(account, server, channelId, hash)
  const stop = () => {
    unsubscribe()
    mark.removeEventListener('abort', stop)
  }
  const unsubscribe = store.subscribe(s => {
    if (!valid(s)) return stop()
    if (s.policyPending || !s.settingsLoaded) return
    stop()
    openEventFragment(account, server, channelId, hash)
  })
  mark.addEventListener('abort', stop, { once: true })
}

export function openEventFragment(
  account: AccountSession,
  server: string,
  channelId: number,
  hash: string
) {
  const eventId = parseEventFragment(hash)
  if (!eventId) return
  const s = account.store.getState()
  if (
    s.view?.kind !== 'channel' ||
    s.view.server !== server ||
    s.view.channelId !== channelId ||
    !hostedEventChannel(account, server, channelId)
  )
    return
  s.openDialog({
    kind: 'room_events',
    place: HostedServer.open(account, server),
    channel: String(channelId),
    eventId,
  })
}

// Return the navigation promise to the notification switcher. It holds the
// source account's history entry while the destination checks room access.
export async function openHostedEventRoom(
  account: AccountSession,
  server: string,
  id: number,
  scheduled = true
) {
  const { store, lifetime, identities } = account
  const session = lifetime.sessionMark()
  const state = store.getState()
  if (!Number.isSafeInteger(id) || id <= 0 || !eventMember(state, server, scheduled)) return
  const current = () => !session.aborted && !!hostedEventChannel(account, server, id, scheduled)
  // openChannel can discover missing details. Its final callback checks the
  // actual channel again after discovery and any viewing prompt.
  if (
    session.aborted ||
    (currentServer(state, server) && !destination(state, server, id, scheduled))
  )
    return
  const identity = identities.viewed()
  const peer = identity?.useP2p.getState()
  await store.getState().openChannel(server, id, 'push', undefined, undefined, current)
  const { view } = store.getState()
  // Reopening the same hosted room doesn't change the URL. A P2P view
  // covering it would otherwise remain on screen.
  if (
    current() &&
    view?.kind === 'channel' &&
    view.server === server &&
    view.channelId === id &&
    identity &&
    identities.viewed() === identity &&
    (peer?.server || peer?.home) &&
    peer.server === identity.useP2p.getState().server &&
    peer.home === identity.useP2p.getState().home
  )
    identity.p2p.closeHome()
}
