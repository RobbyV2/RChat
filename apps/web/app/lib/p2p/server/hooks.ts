import type { RichEmbed } from '../../types'
import { hookManagerBits } from '../acl/rules'
import { b64u, randomBytes } from '../canonical'
import { serverWire } from '../db'
import {
  HOOKS_PER_CHANNEL,
  HOOKS_PER_ROOM,
  hookName,
  hookOf,
  postMark,
  roomHooks,
  type RoomHook,
} from '../hooks'
import { can, channelsOf, membershipOf } from '../state'
import type { ServerCtx } from './context'
import { send } from './messages'
import { ServerError } from './types'

// A room's incoming webhooks: who manages them writes the `hook` register; the keeper's devices
// sign the posts their own instance queued.

export const HOOKS_CANT_TEXT = "You can't manage webhooks in this server"
export const HOOK_UNKNOWN_TEXT = 'Unknown webhook'
// Messages looked back over for a copy of a post.
const RECENT = 200

// Whether we manage the room's webhooks under its rules.
export function managesHooks(cx: ServerCtx, room: string) {
  const s = cx.sumOf(room)
  return membershipOf(s, cx.me) === 'join' && can(s, cx.me, hookManagerBits(s.rules))
}

function manager(cx: ServerCtx, room: string) {
  const s = cx.sumOf(room)
  if (!managesHooks(cx, room)) throw new ServerError(HOOKS_CANT_TEXT)
  if ((s.members[cx.me]?.timeoutUntil ?? -Infinity) > cx.clock.now())
    throw new ServerError("You're timed out in this server")
  return s
}

function textChannel(cx: ServerCtx, room: string, ch: string) {
  const s = cx.sumOf(room)
  if (!channelsOf(s, cx.local.display).some(c => c.id === ch && c.kind === 'text'))
    throw new ServerError('Choose a text channel')
}

const fields = (hook: { name: string; ch: string; av?: string | null }) => ({
  name: hook.name.trim(),
  ch: hook.ch,
  ...(hook.av ? { av: hook.av } : {}),
})

// A new webhook we keep. Returns its id.
export async function createHook(
  cx: ServerCtx,
  room: string,
  hook: { name: string; ch: string; av?: string | null }
) {
  if (!hookName(hook.name)) throw new ServerError('Webhook name must be 1 to 80 characters')
  const id = b64u(randomBytes(16))
  await cx.locked(room, async () => {
    manager(cx, room)
    textChannel(cx, room, hook.ch)
    const all = roomHooks(cx.sumOf(room).hooks)
    if (all.length >= HOOKS_PER_ROOM)
      throw new ServerError('This server has the most webhooks it can have')
    if (all.filter(h => h.ch === hook.ch).length >= HOOKS_PER_CHANNEL)
      throw new ServerError('This channel has the most webhooks it can have')
    await cx.emitNow(room, 'hook', () => ({ id, ...fields(hook), keeper: cx.me }))
    if (!cx.sumOf(room).hooks[id]) throw new ServerError("Couldn't make the webhook")
  })
  return id
}

// Renames or moves a webhook, makes us its keeper, or removes it. What the write does not
// name stays as it is.
export async function changeHook(
  cx: ServerCtx,
  room: string,
  id: string,
  change: { name: string; ch: string; av?: string | null } | { takeOver: true } | { remove: true }
) {
  await cx.locked(room, async () => {
    const s = manager(cx, room)
    const raw = s.hooks[id]
    const cur = hookOf(raw)
    if (!raw || !cur) throw new ServerError(HOOK_UNKNOWN_TEXT)
    if ('remove' in change) {
      await cx.emitNow(room, 'hook', () => ({ ...raw, gone: true }))
      return
    }
    if ('takeOver' in change) {
      await cx.emitNow(room, 'hook', () => ({ ...raw, keeper: cx.me }))
      return
    }
    if (!hookName(change.name)) throw new ServerError('Webhook name must be 1 to 80 characters')
    textChannel(cx, room, change.ch)
    if (
      change.ch !== cur.ch &&
      roomHooks(s.hooks).filter(h => h.ch === change.ch).length >= HOOKS_PER_CHANNEL
    )
      throw new ServerError('This channel has the most webhooks it can have')
    const { av: _av, ...rest } = raw
    await cx.emitNow(room, 'hook', () => ({ ...rest, ...fields(change) }))
  })
}

export function hooksOf(cx: ServerCtx, room: string): RoomHook[] {
  return roomHooks(cx.sumOf(room).hooks)
}

// Whether a message that carries post `hp` of webhook `hook` is held here.
async function posted(cx: ServerCtx, room: string, hook: RoomHook, hp: string) {
  const range = IDBKeyRange.bound([room, 'msg', ''], [room, 'msg', '￿'])
  let cursor = await cx.db
    .transaction('events')
    .store.index('room_type_sort')
    .openCursor(range, 'prev')
  // Posts are signed in order, so a copy another device of ours signed is among the newest. One
  // further back shows once all the same, by the display rule.
  for (let seen = 0; cursor && seen < RECENT; seen++) {
    const r = cursor.value
    if (r.sender === cx.me && r.chan === hook.ch && r.layer === 'c') {
      const mark = postMark(serverWire(r).c)
      if (mark && mark.hook === hook.id && mark.hp === hp) return true
    }
    cursor = await cursor.continue()
  }
  return false
}

export type PostOutcome = 'signed' | 'held' | 'not_keeper'

// Signs post `hp` of the webhook `id` into its channel, unless a device of ours already did.
// `not_keeper`: the room no longer has us sign this webhook's posts.
export async function signPost(
  cx: ServerCtx,
  room: string,
  id: string,
  post: { hp: string; body: string; emb: RichEmbed[] }
): Promise<PostOutcome> {
  const hook = hookOf(cx.sumOf(room).hooks[id])
  if (!hook || hook.keeper !== cx.me || !managesHooks(cx, room)) return 'not_keeper'
  if (await posted(cx, room, hook, post.hp)) return 'held'
  await send(cx, room, {
    ch: hook.ch,
    body: post.body,
    ...(post.emb.length ? { emb: post.emb } : {}),
    post: { hook: id, hp: post.hp },
  })
  return 'signed'
}
