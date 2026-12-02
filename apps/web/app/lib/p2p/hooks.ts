import { bytesOf, utf8 } from './canonical'
import { isKeyId } from './keys'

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

const COLOR = /^#[0-9a-f]{6}$/i

export const hookName = (x: unknown): x is string =>
  typeof x === 'string' && x.trim() !== '' && Array.from(x).length <= HOOK_NAME_MAX

// A `hook` write that is read: a removal (`gone`), or a whole webhook.
export function validHook(c: Fields): boolean {
  if (bytesOf(c.id, 16) === null || bytesOf(c.ch, 8) === null) return false
  if (utf8(JSON.stringify(c)).length > 4096) return false
  if (c.gone === true) return true
  return (
    (c.gone === undefined || c.gone === false) &&
    hookName(c.name) &&
    isKeyId(c.keeper) &&
    (c.av === undefined || (typeof c.av === 'string' && COLOR.test(c.av)))
  )
}

export function hookOf(c: Fields | undefined | null): RoomHook | null {
  if (!c || c.gone || !validHook(c)) return null
  const { id, name, av, ch, keeper } = c
  return typeof id === 'string' &&
    typeof name === 'string' &&
    typeof ch === 'string' &&
    typeof keeper === 'string'
    ? { id, name, ch, keeper, ...(typeof av === 'string' ? { av } : {}) }
    : null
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
  const sorted = [...values].sort(
    (a, b) => a.ts - b.ts || (a.id < b.id ? -1 : a.id === b.id ? 0 : 1)
  )
  const counts = new Map<string, number>()
  const kept = new Map<string, T>()
  for (const write of sorted) {
    const c = write.c
    if (typeof c.id !== 'string' || typeof c.ch !== 'string' || c.gone === true) continue
    const n = counts.get(c.ch) ?? 0
    if (n >= HOOKS_PER_CHANNEL) continue
    counts.set(c.ch, n + 1)
    kept.set(c.id, c)
    if (kept.size === HOOKS_PER_ROOM) break
  }
  return kept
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
  if (!c) return null
  const { hook, hp } = c
  return typeof hook === 'string' &&
    bytesOf(hook, 16) !== null &&
    typeof hp === 'string' &&
    hp !== '' &&
    hp.length <= HOOK_POST_MAX
    ? { hook, hp }
    : null
}

export const KEEPER_NOTE =
  'A device of the person who made the webhook signs its posts. Posts wait until one is online.'
export const NO_FILES_NOTE = 'Posts carry text and embeds, not files.'
export const SIZE_NOTE = 'Posts over 16 KiB are refused.'
