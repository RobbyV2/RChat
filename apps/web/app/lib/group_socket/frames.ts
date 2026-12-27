import { decode } from '../api/gen'
import { choice, lit, obj, str } from '../schema'
import type { WsEvent } from '../types'

export const GROUP_LIMIT = 16
export const SERVER_LIMIT = 1_000

const validKey = (key: string) => /^[a-z0-9-]{1,32}$/.test(key) && key !== 'default'
const key = str().refine(validKey, 'a placement key')
const server = str({ min: 1, max: 512 })
const servers = server.array({ max: SERVER_LIMIT })

// Redis IDs have two unsigned 64-bit parts. Converting them to Number loses
// distinctions, including the boundary sent back in a fallback.
const maxPart = '18446744073709551615'
const id = str({ max: 41 }).refine(
  value =>
    /^(0|[1-9]\d{0,19})-(0|[1-9]\d{0,19})$/.test(value) &&
    value.split('-').every(n => n.length < 20 || n <= maxPart),
  'a stream position'
)

export function compareId(a: string, b: string) {
  const [am, as] = a.split('-')
  const [bm, bs] = b.split('-')
  const compare = (l: string, r: string) => l.length - r.length || (l < r ? -1 : l > r ? 1 : 0)
  return compare(am, bm) || compare(as, bs)
}

export type Position = { stream: string; id: string }
const position = obj({
  stream: str({ max: 34 }).refine(
    s => s === 'main' || (s.startsWith('g:') && validKey(s.slice(2))),
    'a stream'
  ),
  id,
})

export const mainHello = obj({
  type: lit('hello'),
  placement: obj({
    groups: obj({ key, servers })
      .array({ max: GROUP_LIMIT })
      .refine(groups => {
        const all = groups.flatMap(g => g.servers)
        return (
          all.length <= SERVER_LIMIT &&
          new Set(all).size === all.length &&
          new Set(groups.map(g => g.key)).size === groups.length
        )
      }, 'unique placement assignments'),
  }),
})
export const groupHello = obj({ type: lit('hello'), group: key, servers, from: id })
export const ping = obj({ type: lit('ping'), at: id })
export const placement = obj({
  type: lit('placement_changed'),
  group: key.nullable(),
  server: server.optional(),
  realtime: choice('own', 'shared'),
  from: id.optional(),
})
export const resync = obj({ type: lit('resync'), servers })

// Construct a path on the same authenticated gateway, never a URL supplied
// as part of a placement notice. Keep a reverse proxy's mount prefix.
export function groupBase(mainUrl: string, origin: string) {
  try {
    const main = new URL(mainUrl)
    const site = new URL(origin)
    if (
      !['http:', 'https:'].includes(site.protocol) ||
      site.username ||
      site.password ||
      main.protocol !== (site.protocol === 'https:' ? 'wss:' : 'ws:') ||
      main.host !== site.host ||
      main.username ||
      main.password ||
      main.search ||
      main.hash ||
      !/\/api\/(?:v1\/)?ws$/.test(main.pathname)
    )
      return null
    return main.origin + main.pathname + '/g/'
  } catch {
    return null
  }
}

const types = [
  'message',
  'message_updated',
  'message_deleted',
  'messages_deleted',
  'media_removed',
  'embeds_resolved',
  'embeds_removed',
  'reaction_added',
  'reaction_removed',
  'poll_updated',
  'message_pinned',
  'message_unpinned',
  'typing',
] as const satisfies readonly WsEvent['type'][]
type StreamEvent = Extract<WsEvent, { type: (typeof types)[number] }> & { server: string }
const allowed = new Set<string>(types)
export const isStreamType = (type: unknown) => typeof type === 'string' && allowed.has(type)

export type Entry = { event: StreamEvent; at: Position }

// The generated decoder removes extension fields. Read at separately and
// require a genuine channel event, including the message inside a full edit.
export function readEntry(raw: Record<string, unknown>): Entry | null {
  if (!isStreamType(raw.type)) return null
  const at = position.parse(raw.at)
  const read = decode.WsEvent.parse(raw)
  if (!at.ok || !read.ok) return null
  const event = read.value
  if (
    !('server' in event) ||
    !event.server ||
    !('channel_id' in event) ||
    event.channel_id == null ||
    ('dm_id' in event && event.dm_id !== null) ||
    ('dm_users' in event && event.dm_users != null)
  )
    return null
  if (
    (event.type === 'message' || event.type === 'message_updated') &&
    event.message &&
    (event.message.channel_id !== event.channel_id || event.message.dm_id !== null)
  )
    return null
  return { event: event as StreamEvent, at: at.value }
}
