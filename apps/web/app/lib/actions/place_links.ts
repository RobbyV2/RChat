import { Link } from 'lucide-react'
import { copyText } from '../clipboard'
import { placeShareUrl, type PlaceTarget } from '../message_links'
import { isEventId } from '../p2p/content'
import { previewServer, serverNames } from '../selectors'
import type { Action, ActionCtx } from './types'

export const copyPlaceLink = (ctx: ActionCtx, place: PlaceTarget) =>
  copyText(placeShareUrl(ctx.acct.shareOrigin, place), 'Link copied', ctx.acct)

type CopyKind = 'server' | 'channel' | 'thread' | 'dm' | 'peer_message'

const peerPlace = (
  room: string,
  ch: string | null = null,
  event: string | null = null,
  thread = false
): PlaceTarget => ({
  kind: 'peer',
  room,
  ch,
  event,
  ...(thread ? { thread: true as const } : {}),
})

export function copyTarget(ctx: ActionCtx, kind: CopyKind): PlaceTarget | null {
  const { target, s, identity } = ctx
  const peer = identity?.useP2p.getState()
  if (target.kind === 'none') {
    if (peer && (peer.home || peer.server)) {
      if (kind === 'server' && peer.server) return peerPlace(peer.server.room)
      if (kind === 'channel' && peer.server?.ch) return peerPlace(peer.server.room, peer.server.ch)
      if (kind === 'dm' && peer.chat && !peer.chat.ch) return peerPlace(peer.chat.room)
      if (kind === 'thread' && peer.panel === 'thread' && peer.thread) {
        return peerPlace(peer.thread.room, peer.thread.ch, peer.thread.root, true)
      }
      return null
    }
    const view = s.view
    if (kind === 'thread' && s.panel?.kind === 'thread' && view)
      return { kind: 'thread', place: view, root: s.panel.root.id }
    if (kind === 'dm' && view?.kind === 'dm') return view
    if (kind === 'channel' && view?.kind === 'channel') return view
    if (kind === 'server' && view?.kind === 'channel')
      return { kind: 'server', server: view.server }
    return null
  }
  switch (kind) {
    case 'server':
      if (target.kind === 'server')
        return serverNames(s).includes(target.server) || previewServer(s) === target.server
          ? { kind: 'server', server: target.server }
          : null
      return target.kind === 'p2p_server' && target.v.me === 'join' ? peerPlace(target.v.id) : null
    case 'channel':
      if (target.kind === 'channel')
        return { kind: 'channel', server: target.server, channelId: target.channel.id }
      return target.kind === 'p2p_channel' && target.v.me === 'join'
        ? peerPlace(target.v.id, target.ch.id)
        : null
    case 'dm':
      if (target.kind === 'dm') return { kind: 'dm', dmId: target.dm.id }
      if (target.kind === 'p2p_contact' && peer) {
        const room = Object.values(peer.rooms).find(r => r.peer === target.c.ik)
        if (room) return peerPlace(room.id)
      }
      return null
    case 'thread':
      return target.kind === 'thread' ? (target.place ?? null) : null
    case 'peer_message':
      return target.kind === 'p2p_message' && target.chat.place && isEventId(target.p.id)
        ? peerPlace(target.chat.place.room, target.chat.place.ch, target.p.id)
        : null
  }
}

// The palette's existing conversation command follows the open hosted or peer conversation.
export const openConversationLink = (ctx: ActionCtx) =>
  ctx.target.kind === 'none' ? (copyTarget(ctx, 'channel') ?? copyTarget(ctx, 'dm')) : null

function copying(
  id: string,
  title: string,
  kind: CopyKind,
  scope: Action['scope'],
  targets: Action['targets'],
  order: number
): Action {
  return {
    id,
    title,
    icon: Link,
    scope,
    targets,
    order,
    orderFor: ({ target }) => {
      if (target.kind === 'p2p_server') return 295
      if (target.kind === 'p2p_channel') return 395
      return order
    },
    keywords: ['copy', 'place', 'link', 'url'],
    available: ctx =>
      (ctx.target.kind !== 'none' || (kind !== 'channel' && kind !== 'dm')) &&
      copyTarget(ctx, kind) !== null,
    run: ctx => {
      const target = copyTarget(ctx, kind)
      if (target) void copyPlaceLink(ctx, target)
    },
  }
}

export const placeLinkActions: Action[] = [
  copying(
    'server_copy_link',
    'Copy Server Link',
    'server',
    'server',
    ['server', 'p2p_server'],
    890
  ),
  copying(
    'channel_copy_link',
    'Copy Channel Link',
    'channel',
    'channel',
    ['channel', 'p2p_channel'],
    890
  ),
  copying('dm_copy_link', 'Copy DM Link', 'dm', 'dm', ['dm', 'p2p_contact'], 890),
  copying('thread_copy_link', 'Copy Thread Link', 'thread', 'channel', ['thread'], 890),
  copying(
    'p2p_message_copy_link',
    'Copy Message Link',
    'peer_message',
    'p2p',
    ['p2p_message'],
    805
  ),
]
