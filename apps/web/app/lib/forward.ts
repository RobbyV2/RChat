import { plainLine } from './replies'
import { LIMITS, isEventId, type Attachment, type Fwd, type FwdSrc } from './p2p/content'
import { readableNow } from './public_reading'
import type { RChatState } from './store_types'
import type { Message, Poll, SiteSettings, UserRef } from './types'
import { defineSetting, sessionStore, type SettingPlace } from './settings'
import { anything, int, jsonOr, obj } from './schema'
import { parsePlaceLink, placeShareUrl } from './message_links'

// A copied message and the place whose viewing and forwarding rules apply to it.
export type ForwardSource =
  | { kind: 'direct'; identity?: string }
  | { kind: 'channel'; id: number; server?: string }
  | { kind: 'p2p'; room: string; ch: string; identity?: string }

export interface ForwardClip {
  kind?: 'forward'
  // A local place URL for inserting the link to the copied message.
  path?: string
  source?: ForwardSource
  quoted?: ForwardSource
  id: number
  author: UserRef | null
  snippet: string
  has_media: boolean
  // An explicit choice for this copy, retained when reopening the composer.
  include_attachments?: false
  // A hosted device share or an unavailable-file notice has no site-hosted bytes to copy.
  file_unavailable?: true
  has_poll?: true
  created_at: number
  // The whole text, for forwards into P2P conversations (which copy it).
  body?: string
  // Copied from a P2P conversation: `id` is local, there is no instance message to point at.
  p2p?: boolean
  // The P2P message's event id, which members who have it can find, and when its original was
  // sent (ms, as its author's device signed it).
  ev?: string
  sent_ts?: number
  // An end-to-end encrypted message: its text stays out of the copy and is opened again when
  // the forward is sent.
  e2ee?: true
}

export interface LinkClip {
  kind: 'link'
  path: string
  identity?: string
  message?: ForwardClip
}

export type ComposerClip = ForwardClip | LinkClip
export type CopiedMessage =
  Message | ForwardClip | (() => Promise<Message | ForwardClip | undefined>)
export const activeForward = (clip: ComposerClip | null) => (clip?.kind === 'link' ? null : clip)
export const clipMessage = (clip: ComposerClip | null) =>
  clip?.kind === 'link' ? (clip.message ?? null) : clip

// Only a place address relative to this account can come back from device storage.
export function clipPath(path: unknown) {
  if (typeof path !== 'string' || !path.startsWith('/')) return null
  const origin = 'https://clip.invalid'
  const place = parsePlaceLink(origin + path, [origin])
  return place ? placeShareUrl('', place) : null
}

export const BODY_MAX = 4000

export const forwardKey = (username: string) => `rchat_forward:${username}`

// Only this tab resumes an interrupted export. Its receipt is separate from the portable copy.
export const forwardReceiptKey = (home: SettingPlace, username: string) =>
  home.scoped(`rchat_forward_receipt:${username}`)

export const forgetForwardReceipt = (home: SettingPlace, username: string) =>
  sessionStore.removeItem(forwardReceiptKey(home, username))

export const canForward = (m: Message) =>
  m.expires_at == null && !m.e2ee?.timer && (m.kind === 'user' || m.kind === 'poll') && m.id > 0

export const ENCRYPTED_SNIPPET = 'Encrypted message'

// The original author and time travel with forwards of forwards (the server does the same).
export const clipOf = (m: Message, server?: string): ForwardClip => ({
  source:
    m.channel_id == null
      ? { kind: 'direct' }
      : { kind: 'channel', id: m.channel_id, ...(server ? { server } : {}) },
  id: m.id,
  author: m.forward ? m.forward.author : m.author,
  snippet: plainLine(m.content),
  ...(m.poll || m.kind === 'poll' ? { has_poll: true as const } : {}),
  has_media: (m.media !== null && !m.media.removed) || !!m.forward?.dropped,
  ...(m.media?.kind === 'p2p' || (!m.media && m.forward?.dropped)
    ? { file_unavailable: true as const }
    : {}),
  created_at: m.forward?.created_at ?? m.created_at,
  ...(m.e2ee
    ? {
        e2ee: true as const,
        snippet: ENCRYPTED_SNIPPET,
        has_media: !!m.e2ee.media && !m.e2ee.media.removed,
      }
    : { body: [...m.content].slice(0, BODY_MAX).join('') }),
})

const isUser = (u: unknown): u is UserRef => {
  if (typeof u !== 'object' || u === null) return false
  const { username, display_name, avatar_kind, avatar_color } = u as Record<string, unknown>
  return (
    typeof username === 'string' &&
    typeof display_name === 'string' &&
    (avatar_kind === 'identicon' || avatar_kind === 'color') &&
    (avatar_color === null || avatar_color === undefined || typeof avatar_color === 'string')
  )
}

const isSource = (value: unknown): value is ForwardSource => {
  if (!value || typeof value !== 'object' || !('kind' in value)) return false
  if (
    'identity' in value &&
    (typeof value.identity !== 'string' || !/^[a-zA-Z0-9_-]{1,64}$/.test(value.identity))
  )
    return false
  if (value.kind === 'direct') return true
  if (value.kind === 'channel')
    return (
      'id' in value &&
      typeof value.id === 'number' &&
      Number.isSafeInteger(value.id) &&
      value.id > 0 &&
      (!('server' in value) || typeof value.server === 'string')
    )
  return (
    value.kind === 'p2p' &&
    'room' in value &&
    typeof value.room === 'string' &&
    'ch' in value &&
    typeof value.ch === 'string'
  )
}

function readForward(clip: unknown): ForwardClip | null {
  if (typeof clip !== 'object' || clip === null) return null
  const { id, author, snippet, has_media, created_at, body, p2p, source, quoted, ev, sent_ts } =
    clip as Record<string, unknown>
  if (
    !isSource(source) ||
    (quoted !== undefined && !isSource(quoted)) ||
    typeof id !== 'number' ||
    !Number.isSafeInteger(id) ||
    id <= 0 ||
    (author !== null && !isUser(author)) ||
    typeof snippet !== 'string' ||
    typeof has_media !== 'boolean' ||
    typeof created_at !== 'number' ||
    (body !== undefined && typeof body !== 'string') ||
    (p2p !== undefined && p2p !== true)
  )
    return null
  const files = (clip as Record<string, unknown>).include_attachments
  if (files !== undefined && typeof files !== 'boolean') return null
  const path = clipPath((clip as Record<string, unknown>).path)
  return {
    source,
    ...(path ? { path } : {}),
    ...(quoted ? { quoted } : {}),
    ...(typeof body === 'string' ? { body: [...body].slice(0, BODY_MAX).join('') } : {}),
    ...(p2p === true ? { p2p: true } : {}),
    ...(isEventId(ev) ? { ev } : {}),
    ...(typeof sent_ts === 'number' && Number.isSafeInteger(sent_ts) && sent_ts >= 0
      ? { sent_ts }
      : {}),
    id,
    author:
      author === null
        ? null
        : {
            username: author.username,
            display_name: author.display_name,
            avatar_kind: author.avatar_kind,
            avatar_color: author.avatar_color ?? null,
            avatar_image: null,
          },
    snippet: [...snippet].slice(0, 200).join(''),
    has_media,
    ...((clip as Record<string, unknown>).file_unavailable === true
      ? { file_unavailable: true as const }
      : {}),
    ...(files === false ? { include_attachments: false as const } : {}),
    ...((clip as Record<string, unknown>).has_poll === true ? { has_poll: true as const } : {}),
    ...((clip as Record<string, unknown>).e2ee === true ? { e2ee: true as const } : {}),
    created_at,
  }
}

const storedClip = obj({ v: int(), clip: anything })

export function parseComposerClip(raw: string | null): ComposerClip | null {
  const data = jsonOr(raw, storedClip, null)
  if (data?.v === 1) return readForward(data.clip)
  if (data?.v !== 2 && data?.v !== 3) return null
  const value = data.clip
  if (
    data.v === 3 &&
    !(value && typeof value === 'object' && 'kind' in value && value.kind === 'link')
  ) {
    const clip = readForward(value)
    return clip?.include_attachments === false ? clip : null
  }
  if (
    !value ||
    typeof value !== 'object' ||
    !('kind' in value) ||
    value.kind !== 'link' ||
    !('path' in value)
  )
    return null
  const path = clipPath(value.path)
  if (!path) return null
  const identity = 'identity' in value ? value.identity : undefined
  if (
    identity !== undefined &&
    (typeof identity !== 'string' || !/^[a-zA-Z0-9_-]{1,64}$/.test(identity))
  )
    return null
  const message = 'message' in value ? readForward(value.message) : null
  if (data.v === 3 && (message?.include_attachments !== false || message.path !== path)) return null
  return {
    kind: 'link',
    path,
    ...(identity ? { identity } : {}),
    ...(message?.path === path ? { message } : {}),
  }
}

export const parseForward = (raw: string | null) => activeForward(parseComposerClip(raw))

export const forwardValue = (clip: ComposerClip | null) =>
  clip
    ? JSON.stringify({
        v: clipMessage(clip)?.include_attachments === false ? 3 : clip.kind === 'link' ? 2 : 1,
        clip,
      })
    : null

export const FORWARD_FILES_UNSUPPORTED = 'This site needs an update to forward without attachments.'
export const FORWARD_FILE_UNAVAILABLE =
  "This attachment can't be copied here. Turn off Include attachments to forward the message."
export const FORWARD_NO_TEXT = 'This message has no text to copy here.'

export const forwardSetting = defineSetting<ComposerClip | null, [string]>({
  scope: 'account',
  key: forwardKey,
  decode: parseComposerClip,
  encode: forwardValue,
})

// Whether a forward of clip `id` is already queued, sending or failed in this scope's outbox
// (one at a time; a failed one is retried or deleted from its row).
export const forwardPending = (outbox: readonly { msg: Message }[] | undefined, id: number) =>
  !!outbox?.some(o => o.msg.forward?.source_id === id)

// Where a forward goes: an instance channel or thread (its server) or DM (null), or a P2P
// conversation or server channel.
export type ForwardDestination =
  { kind: 'instance'; server: string | null } | { kind: 'p2p'; room: string; ch: string | null }

type Site = Pick<SiteSettings, 'server_joining' | 'public_reading' | 'guests_enabled'>

// The server of an instance draft: a channel's, a thread's (its root's channel), none for a DM.
export const instanceServer = (
  s: Pick<RChatState, 'servers' | 'panel' | 'view'>,
  key: string
): string | null => {
  const id = key.startsWith('c')
    ? Number(key.slice(1))
    : s.panel?.kind === 'thread' && key === `t${s.panel.root.id}`
      ? s.panel.root.channel_id
      : null
  if (key.startsWith('d')) return null
  const found =
    id == null
      ? undefined
      : Object.values(s.servers).find(d => d.channels.some(c => c.id === id))?.name
  return found ?? (s.view?.kind === 'channel' ? s.view.server : null)
}

// A P2P draft key: a conversation's room, or a server channel or thread in it.
export const p2pDestination = (key: string): ForwardDestination => {
  const [room, ch] = key.split('#')[0].split('/')
  return { kind: 'p2p', room, ch: ch || null }
}

const serverOf = (s: Pick<RChatState, 'servers'>, source: ForwardSource & { kind: 'channel' }) =>
  Object.values(s.servers).find(d => d.channels.some(c => c.id === source.id))?.name ??
  source.server

// Whether "Show where it's from" starts on, or null when there is no choice: a direct message
// always says it is one, and a P2P message copied to the instance carries nothing.
export const forwardSourceDefault = (
  clip: Pick<ForwardClip, 'source'>,
  destination: ForwardDestination,
  s: Pick<RChatState, 'servers'>,
  site: Site
): boolean | null => {
  const source = clip.source
  if (!source || source.kind === 'direct') return null
  if (source.kind === 'p2p')
    return destination.kind === 'p2p'
      ? destination.room === source.room && destination.ch !== null
      : null
  const server = serverOf(s, source)
  if (destination.kind === 'instance' && server && server === destination.server) return true
  const d = server ? s.servers[server] : undefined
  return d ? readableNow(d.public_read ?? null, d.has_password, site) : false
}

// Where a clip is from as its sender sees it. `restricted`: not everyone in the server sees the
// channel, so its name stays inside.
export interface SourceNames {
  server: string
  channel: string | null
  restricted: boolean
}

// An instance channel as the server says a forward that shows its source would name it.
export const hostedSourceNames = (
  shown: { server: string; channel?: string | null } | null
): SourceNames | null =>
  shown
    ? { server: shown.server, channel: shown.channel ?? null, restricted: !shown.channel }
    : null

interface P2pServerSource {
  name: string
  channels: readonly { id: string; name: string; everyoneSees: boolean }[]
}

export const p2pSourceNames = (v: P2pServerSource | undefined, ch: string): SourceNames | null => {
  if (!v) return null
  const c = v.channels.find(x => x.id === ch)
  return { server: v.name, channel: c?.name ?? null, restricted: !c?.everyoneSees }
}

// What the copy says of where it's from: a direct message always says so, a room or server only
// when its sender shows it, its channel only when everyone there sees it.
export const shownSource = (names: SourceNames | null, show: boolean) =>
  show && names ? { server: names.server, channel: names.restricted ? null : names.channel } : null

const clipped = (name: string) => [...name].slice(0, LIMITS.name).join('')

export const fwdSource = (
  source: ForwardSource | undefined,
  names: SourceNames | null,
  show: boolean
): FwdSrc | undefined => {
  if (!source) return undefined
  if (source.kind === 'direct') return { dm: true }
  const shown = shownSource(names, show)
  if (!shown?.server.trim()) return undefined
  const cn = shown.channel?.trim() ? clipped(shown.channel) : null
  return { rn: clipped(shown.server), ...(cn ? { cn } : {}) }
}

// A P2P copy of a clip: its author's name, time and text, the original's event id and where
// it's from as `src` says.
export const p2pForward = (
  clip: ForwardClip,
  src: FwdSrc | undefined,
  files?: Attachment[],
  poll?: Poll
): Fwd => ({
  name: clip.author?.display_name ?? 'Deleted user',
  ts: clip.sent_ts ?? clip.created_at * 1000,
  body: clip.body ?? clip.snippet,
  ...(files?.length ? { att: files } : {}),
  ...(poll ? { poll } : {}),
  ...(clip.ev ? { ev: clip.ev } : {}),
  ...(src ? { src } : {}),
})
