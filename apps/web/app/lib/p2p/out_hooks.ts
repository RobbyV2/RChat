import { bytesOf, utf8 } from './canonical'
import { hookName } from './hooks'
import { isKeyId } from './keys'

// Outgoing webhooks of a room: the `hook_out` register (one per webhook id) names each webhook,
// the events it sends and the member whose devices hand them to that member's own instance (the
// keeper). The destination URL and its secret stay on that instance and never enter the room.

export const OUT_HOOKS_PER_ROOM = 10

export const OUT_EVENTS: readonly string[] = [
  'message.created',
  'message.updated',
  'message.deleted',
  'member.joined',
  'member.left',
  'reaction.added',
  'reaction.removed',
  'poll.ended',
]

export interface RoomOutHook {
  id: string
  name: string
  events: string[]
  keeper: string
}

type Fields = Record<string, unknown>

const eventList = (x: unknown): x is string[] =>
  Array.isArray(x) &&
  x.length > 0 &&
  x.length <= OUT_EVENTS.length &&
  x.every(e => typeof e === 'string' && e.length <= 32)

// A `hook_out` write that is read: a removal (`gone`), or a whole webhook.
export function validOutHook(c: Fields): boolean {
  if (bytesOf(c.id, 16) === null) return false
  if (utf8(JSON.stringify(c)).length > 4096) return false
  if (c.gone === true) return true
  return (
    (c.gone === undefined || c.gone === false) &&
    hookName(c.name) &&
    isKeyId(c.keeper) &&
    eventList(c.events)
  )
}

// Event names this version does not know are left out, never refused.
export function outHookOf(c: Fields | undefined | null): RoomOutHook | null {
  if (!c || c.gone || !validOutHook(c)) return null
  const { id, name, events, keeper } = c
  return typeof id === 'string' &&
    typeof name === 'string' &&
    typeof keeper === 'string' &&
    eventList(events)
    ? { id, name, keeper, events: OUT_EVENTS.filter(e => events.includes(e)) }
    : null
}

export interface OutHookWrite<T extends Fields> {
  id: string
  ts: number
  c: T
}

// The room cap, applied after one signed value per webhook was chosen: the oldest writes stay.
export function keptOutHooks<T extends Fields>(
  values: readonly OutHookWrite<T>[]
): ReadonlyMap<string, T> {
  const sorted = [...values].sort(
    (a, b) => a.ts - b.ts || (a.id < b.id ? -1 : a.id === b.id ? 0 : 1)
  )
  const kept = new Map<string, T>()
  for (const write of sorted) {
    const c = write.c
    if (typeof c.id !== 'string' || c.gone === true) continue
    kept.set(c.id, c)
    if (kept.size === OUT_HOOKS_PER_ROOM) break
  }
  return kept
}

// The outgoing webhooks a room's summary lists, by name.
export const roomOutHooks = (hooks: Record<string, Fields> | undefined | null): RoomOutHook[] =>
  Object.values(hooks ?? {})
    .flatMap(c => {
      const h = outHookOf(c)
      return h ? [h] : []
    })
    .sort((a, b) => a.name.localeCompare(b.name) || (a.id < b.id ? -1 : 1))

// Someone in a room, as a delivery names them.
export interface OutUser {
  username: string
  display_name: string
}

// One event of a room as the keeper's instance takes it.
export interface OutEvent {
  id: string
  type: string
  message?: {
    id: string
    channel_id: string
    thread_root_id: string | null
    author: OutUser
    content: string
    created_at: number
    edited_at: number | null
  }
  channel_id?: string
  thread_root_id?: string | null
  ids?: string[]
  message_id?: string
  emoji?: string
  count?: number
  user?: OutUser
  kicked?: boolean
  banned?: boolean
}

export const OUT_KEEPER_NOTE =
  'A device of the person who made the webhook hands events to their own instance, which sends them. Nothing is sent while none is online.'
export const OUT_ROOM_NOTE =
  'The URL and its secret stay on that instance. The server never sees them.'
