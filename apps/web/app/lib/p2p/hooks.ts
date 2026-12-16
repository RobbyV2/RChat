import { jsonText } from './canonical'
import { answer, core } from './core_load'
import { registerKept, registerRead } from './register_read'

// Incoming webhooks of a room: the `hook` register (one per webhook id) names each webhook, its
// channel and the member whose devices sign its posts (the keeper). The URL and its token stay on
// the keeper's own instance and never enter the room.

export const HOOKS_PER_CHANNEL = 15
export const HOOKS_PER_ROOM = 100
export const HOOK_NAME_MAX = 80
// A post id, as the keeper's instance numbers its posts.
export const HOOK_POST_MAX = 24

export interface RoomHook {
  id: string
  name: string
  // `#rrggbb`, or absent for the picture drawn from the webhook's id.
  av?: string
  ch: string
  keeper: string
}

type Fields = Record<string, unknown>

export const hookName = (x: unknown): x is string =>
  typeof x === 'string' && x.trim() !== '' && Array.from(x).length <= HOOK_NAME_MAX

// A `hook` write that is read: a removal (`gone`), or a whole webhook.
export function validHook(c: Fields): boolean {
  return registerRead('hook', c).valid
}

export function hookOf(c: Fields | undefined | null): RoomHook | null {
  return c ? registerRead<RoomHook>('hook', c).read : null
}

export interface HookWrite<T extends Fields> {
  id: string
  ts: number
  c: T
}

// The room and channel caps, applied after one signed value per webhook was chosen: the oldest
// writes stay.
export function keptHooks<T extends Fields>(
  values: readonly HookWrite<T>[]
): ReadonlyMap<string, T> {
  return registerKept('hook', values)
}

// The webhooks a room's summary lists, by name.
export const roomHooks = (hooks: Record<string, Fields> | undefined | null): RoomHook[] =>
  Object.values(hooks ?? {})
    .flatMap(c => {
      const h = hookOf(c)
      return h ? [h] : []
    })
    .sort((a, b) => a.name.localeCompare(b.name) || (a.id < b.id ? -1 : 1))

// What a message says about the webhook post it carries: the webhook's id and the post's id.
export const postMark = (c: Fields | null | undefined): { hook: string; hp: string } | null => {
  const mark = c ? core().postMark(jsonText(c)) : undefined
  return mark === undefined ? null : answer(mark)
}

export const KEEPER_NOTE =
  'A device of the person who made the webhook signs its posts. Posts wait until one is online.'
export const NO_FILES_NOTE = 'Posts carry text and embeds, not files.'
export const SIZE_NOTE = 'Posts over 16 KiB are refused.'
