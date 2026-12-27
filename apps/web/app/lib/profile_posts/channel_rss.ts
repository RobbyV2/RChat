import type { RoomChannel } from '../api/gen'
import { publicFeedCheck, type PublicRequest } from '../api/public'
import type { AccountSession } from '../client/session'
import { hasBit } from '../perms'
import { publicReadingAllowed } from '../public_reading'
import type { RChatState } from '../store_types'
import { ChannelPermBit } from '../types'
import { readsHistory } from '../visit/room_visits'

export type RssTarget = number | { publication: string; channel: RoomChannel } | { author: string }

const guests = (s: RChatState) =>
  !s.streamer && !s.authExpired && !s.signedOut && s.settings.guests_enabled

const readable = (s: RChatState) => guests(s) && publicReadingAllowed(s.settings)

export const profileRssCandidate = (s: RChatState, author: string) =>
  guests(s) && s.blocked[author] !== true

export function rssCandidate(s: RChatState, id: number) {
  if (
    !readable(s) ||
    !Number.isSafeInteger(id) ||
    id <= 0 ||
    s.view?.kind !== 'channel' ||
    s.view.channelId !== id
  )
    return null
  const server = s.servers[s.view.server]
  if (server?.public_read !== true) return null
  const channel = server.channels.find(c => c.id === id)
  return channel?.kind === 'text' && !channel.sensitive && !channel.restrict_view ? channel : null
}

export function roomRssCandidate(s: RChatState, channel: RoomChannel) {
  return (
    readable(s) &&
    s.settings.p2p &&
    s.settings.widget_bridge &&
    channel.kind === 'text' &&
    !channel.sensitive &&
    hasBit(channel.my_perms, ChannelPermBit.ViewChannels) &&
    readsHistory(channel)
  )
}

function viewing(account: AccountSession, target: RssTarget) {
  if (account.mode !== 'shown') return null
  const s = account.store.getState()
  if (typeof target === 'number') return rssCandidate(s, target) ? s.view : null
  if ('author' in target) return profileRssCandidate(s, target.author) ? target : null
  const { publication, channel } = target
  const open = account.rooms.useRooms.getState().open
  return open?.id === publication && open.ch === channel.id && roomRssCandidate(s, channel)
    ? open
    : null
}

// Probe precisely the address a subscriber will receive. A challenge or
// refusal leaves the link unavailable. Never retry with account credentials.
export async function publicRss(
  account: AccountSession,
  target: RssTarget,
  signal: AbortSignal,
  send?: Parameters<PublicRequest['send']>[0]
) {
  const session = account.lifetime.sessionMark()
  const original = viewing(account, target)
  if (!original || signal.aborted) return null
  const origin = account.shareOrigin
  try {
    const stop = AbortSignal.any([session, signal])
    const request = publicFeedCheck(
      origin,
      typeof target === 'number' || 'author' in target
        ? target
        : { publication: target.publication, channel: target.channel.id },
      stop
    )
    const response = await request.send(send)
    if (
      stop.aborted ||
      origin !== account.shareOrigin ||
      original !== viewing(account, target) ||
      response.status !== 200 ||
      response.redirected ||
      response.headers.get('content-type')?.split(';')[0].trim().toLowerCase() !==
        'application/rss+xml'
    )
      return null
    return request.url
  } catch {
    return null
  }
}
