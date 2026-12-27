import { visibleLinks } from './invite'
import type { Message, MessageLocation } from './types'
import { bytesOf } from './p2p/canonical'
import {
  accountPath,
  messagePath,
  parseAccountPath,
  parsePath,
  serverPath,
  viewPath,
  type MessageTarget,
  type View,
} from './view'

// `{origin}/s/{server}/{channel}/{id}/`, `{origin}/s/{server}/{channel}/t/{root}/{id}/` for
// thread replies and `{origin}/dm/{dm}/{id}/`. Null when the message's place isn't known.
export const messageLinkUrl = (
  m: Pick<Message, 'id' | 'channel_id' | 'dm_id' | 'thread_root_id'>,
  server: string | null,
  origin: string
) => {
  const { id, channel_id, dm_id, thread_root_id } = m
  if (dm_id !== null)
    return `${origin}${messagePath({ place: { kind: 'dm', dmId: dm_id }, thread: thread_root_id, id })}`
  if (channel_id === null || server === null) return null
  const place = { kind: 'channel' as const, server, channelId: channel_id }
  return `${origin}${messagePath({ place, thread: thread_root_id, id })}`
}

export type PlaceTarget =
  | View
  | MessageTarget
  | { kind: 'server'; server: string }
  | { kind: 'thread'; place: View; root: number }
  | { kind: 'peer'; room: string; ch: string | null; event: string | null; thread?: true }

const positive = (id: number) => Number.isSafeInteger(id) && id > 0
const safeView = (place: View) => positive(place.kind === 'channel' ? place.channelId : place.dmId)

export function placeLinkPath(target: PlaceTarget): string {
  switch (target.kind) {
    case 'server':
      return serverPath(target.server)
    case 'channel':
    case 'dm':
      return viewPath(target)
    case 'message':
      return messagePath(target)
    case 'thread':
      return `${viewPath(target.place)}t/${target.root}/`
    case 'peer': {
      const channel =
        target.ch === null ? (target.event ? '@dm/' : '') : encodeURIComponent(target.ch) + '/'
      return `/p/${target.room}/${channel}${target.event ? (target.thread ? 't/' : '') + target.event + '/' : ''}`
    }
  }
}

// A freshly opened browser only requests /p/. Room, channel and event stay in the fragment.
export const placeShareUrl = (origin: string, place: PlaceTarget) => {
  const path = placeLinkPath(place)
  return origin + (place.kind === 'peer' ? '/p/#/' + path.slice('/p/'.length) : path)
}

export const parsePlaceLink = (href: string, origins: string[]): PlaceTarget | null => {
  let url: URL
  try {
    url = new URL(href)
  } catch {
    return null
  }
  if (url.protocol !== 'http:' && url.protocol !== 'https:') return null
  if (url.username || url.password || !origins.includes(url.origin)) return null
  const route = parseAccountPath(url.pathname)
  if (!route || route.owner) return null
  const peerPath =
    route.path === '/p/' && url.hash.startsWith('#/') ? '/p/' + url.hash.slice(2) : route.path
  const peer = peerPath.match(/^\/p\/([^/]+)(?:\/([^/]+)(?:\/(?:(t)\/)?([^/]+))?)?\/?$/)
  if (peer) {
    const [, room, raw, thread, event] = peer
    if (!bytesOf(room, 32) || (event && !bytesOf(event, 32))) return null
    try {
      const ch = raw === undefined || (raw === '@dm' && event) ? null : decodeURIComponent(raw)
      return ch !== null && ch.length > 64
        ? null
        : {
            kind: 'peer',
            room,
            ch,
            event: event ?? null,
            ...(thread ? { thread: true as const } : {}),
          }
    } catch {
      return null
    }
  }
  const thread = route.path.match(/^(\/(?:s\/[^/]+\/\d+|dm\/\d+)\/)t\/(\d+)\/?$/)
  if (thread) {
    const place = parsePath(thread[1])
    const root = Number(thread[2])
    return (place?.kind === 'channel' || place?.kind === 'dm') && safeView(place) && positive(root)
      ? { kind: 'thread', place, root }
      : null
  }
  const target = parsePath(route.path)
  if (!target || target.kind === 'admin') return null
  if (target.kind === 'server') return target
  if (target.kind === 'message')
    return positive(target.id) &&
      (target.thread === null || positive(target.thread)) &&
      safeView(target.place)
      ? target
      : null
  return safeView(target) ? target : null
}

// Private browser navigation and sign-in carry the same local fragment, including when an
// installed client's address names an account or uses the full path.
export function privatePeerPath(path: string) {
  const route = parseAccountPath(path)
  if (!route?.path.startsWith('/p/')) return null
  // Even a malformed post link must keep the peer identifiers out of login's query.
  if (route.path.startsWith('/p/#post/') || route.path.startsWith('/p/#/post/'))
    return accountPath(route.path, route.owner)
  const base = 'https://local.invalid'
  const target = parsePlaceLink(new URL(route.path, base).href, [base])
  return target?.kind === 'peer'
    ? accountPath(placeShareUrl(base, target).slice(base.length), route.owner)
    : null
}

export const parseMessageLink = (href: string, origins: string[]): MessageTarget | null => {
  const target = parsePlaceLink(href, origins)
  return target?.kind === 'message' ? target : null
}

export const findPlaceLinks = (content: string, origins: string[]) => {
  const links: { href: string; target: PlaceTarget }[] = []
  for (const href of visibleLinks(content)) {
    const target = parsePlaceLink(href, origins)
    if (target) links.push({ href, target })
    if (links.length === 10) break
  }
  return links
}

interface LinkNode {
  type: string
  url?: string
  children?: LinkNode[]
  data?: { hProperties?: Record<string, unknown> }
}

// Attach the position to the Markdown link itself. A repeated URL consumes one of the ten
// slots at each occurrence, and a spoiler or an image never consumes a visible link's slot.
export const remarkPlaceLinks = (links: readonly { href: string }[]) => () => (tree: unknown) => {
  if (!links.length) return
  const used = new Set<number>()
  const visit = (node: LinkNode) => {
    if (node.data?.hProperties?.['data-spoiler'] !== undefined) return
    if (node.type === 'link') {
      const index = links.findIndex((link, at) => !used.has(at) && link.href === node.url)
      if (index >= 0) {
        used.add(index)
        node.data ??= {}
        node.data.hProperties = { ...node.data.hProperties, 'data-place-index': String(index) }
      }
      return
    }
    node.children?.forEach(visit)
  }
  visit(tree as LinkNode)
}

export const findMessageLinks = (text: string, origins: string[], max = 3): MessageTarget[] => {
  const out: MessageTarget[] = []
  for (const url of visibleLinks(text)) {
    const target = parseMessageLink(url, origins)
    if (!target || out.some(o => o.id === target.id)) continue
    out.push(target)
    if (out.length === max) break
  }
  return out
}

export type CardLabel = 'pin' | 'call' | 'forward' | 'poll'

// What a link card shows instead of a text snippet: pin notices and call logs have no text, and a
// forward without text or attachment says so. `forwarded` marks a forward that still shows its text.
export const cardLabel = (
  card: Pick<MessageLocation, 'kind' | 'forwarded' | 'content' | 'has_media'>
): { label: CardLabel; text: string } | { label: null; forwarded: boolean } => {
  if (card.kind === 'pin') return { label: 'pin', text: 'Pinned a message' }
  if (card.kind === 'call') return { label: 'call', text: 'Call' }
  if (card.kind === 'poll') return { label: 'poll', text: `Poll: ${card.content}` }
  if (card.forwarded && !card.content && !card.has_media)
    return { label: 'forward', text: 'Forwarded message' }
  return { label: null, forwarded: card.forwarded }
}
