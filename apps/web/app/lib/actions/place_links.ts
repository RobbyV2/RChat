import { Link } from 'lucide-react'
import { ask, sendTo } from '../asks'
import { copyText } from '../clipboard'
import { clipAllowed } from '../forward_viewing'
import { draftLinkTarget, insertCopiedPlace } from '../insert_place'
import { setPaletteView } from '../palette_store'
import { messageLinkUrl, parsePlaceLink, placeShareUrl, type PlaceTarget } from '../message_links'
import { peerChat } from './p2p_chat'
import { isEventId } from '../p2p/content'
import { asMessage, looseNumber } from '../p2p/shown_message'
import { previewServer, serverNames } from '../selectors'
import type { Action, ActionCtx } from './types'

async function messageAtLink({ acct, identity }: ActionCtx, place: PlaceTarget) {
  if (place.kind === 'peer' && place.event && !place.thread && identity?.isCurrent()) {
    const p = await identity.messageAtLink(place.room, place.ch, place.event)
    if (!p || !identity.isCurrent()) return
    const name = (who: string) => identity.profileName(who, place.ch ? place.room : undefined)
    const m = asMessage(
      p,
      looseNumber(p),
      0,
      who => identity.p2pUser(who, name(who)),
      identity.useP2p.getState().me ?? ''
    )
    const key = place.ch ? place.room + '/' + place.ch : place.room
    return peerChat.forIdentity(identity).clipForP2p(p, m, name(p.sender), key, acct)
  }
  if (place.kind !== 'message') return
  const session = acct.lifetime.sessionMark()
  const view = place.place
  const server = view.kind === 'channel' ? view.server : null
  if (view.kind === 'channel') {
    await acct.store.getState().discoverChannels(view.server)
    const gate = acct.viewing.instanceTarget(acct.store.getState(), view.server, view.channelId)
    if (session !== acct.lifetime.sessionMark() || !gate || !acct.viewing.canView(gate)) return
  }
  const opts = { around: place.id, limit: 1 }
  const rows = await sendTo(
    acct,
    place.thread !== null
      ? ask.threadMessages(place.thread, opts)
      : view.kind === 'channel'
        ? ask.channelMessages(view.channelId, opts)
        : ask.dmMessages(view.dmId, opts)
  )
  if (session !== acct.lifetime.sessionMark()) return
  const path = placeShareUrl('', place)
  return rows.find(m => m.id === place.id && messageLinkUrl(m, server, '') === path)
}

export function copyPlaceLink(ctx: ActionCtx, place: PlaceTarget) {
  const { target, acct, identity } = ctx
  const message =
    target.kind === 'message'
      ? target.message
      : target.kind === 'p2p_message' && identity && target.row.canForward
        ? peerChat
            .forIdentity(identity)
            .clipForP2p(
              target.p,
              target.m,
              target.chat.ownName(target.p.sender),
              target.chat.draftKey,
              acct
            )
        : target.kind === 'link' &&
            target.openPlace &&
            (place.kind === 'message' || (place.kind === 'peer' && place.event && !place.thread))
          ? () => messageAtLink(ctx, place)
          : undefined
  acct.store
    .getState()
    .copyPlaceClip(
      placeShareUrl('', place),
      message,
      place.kind === 'peer' ? identity?.localId : undefined
    )
  return copyText(placeShareUrl(acct.shareOrigin, place), 'Link copied', acct)
}

export function copyLinkedAddress(ctx: ActionCtx, href: string) {
  const place = parsePlaceLink(href, [ctx.acct.shareOrigin, ctx.acct.conn.origin])
  return place ? copyPlaceLink(ctx, place) : copyText(href, 'Link copied', ctx.acct)
}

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
  {
    id: 'insert_place_link',
    title: 'Insert link',
    scope: 'global',
    icon: Link,
    keepOpen: true,
    keywords: ['place', 'channel', 'thread', 'direct message'],
    available: ({ acct, via }) => via === 'palette' && draftLinkTarget(acct) !== null,
    run: ({ acct }) => {
      const draft = draftLinkTarget(acct)
      if (draft) setPaletteView({ kind: 'links', draft })
    },
  },
  {
    id: 'insert_copied_link',
    title: 'Insert copied link',
    scope: 'global',
    icon: Link,
    keywords: ['paste', 'clipboard', 'place'],
    available: ({ acct, s, via }) =>
      via === 'palette' &&
      draftLinkTarget(acct) !== null &&
      !!s.forwardClip &&
      (s.forwardClip.kind === 'link' || clipAllowed(s, s.forwardClip, acct)),
    run: ({ acct }) => {
      const draft = draftLinkTarget(acct)
      const clip = acct.store.getState().forwardClip
      if (draft && clip) return insertCopiedPlace(acct, clip, draft.insert)
    },
  },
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
