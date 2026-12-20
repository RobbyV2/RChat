import { isRecord } from '../../bytes'
import { digest } from '../hashing'
import { canView, hookManagerBits } from '../acl/rules'
import { can, chanFactsOf, membershipOf, timedOut } from '../state'
import type { Held, AutoDoc } from '../automation_docs'
import type { Carried } from './runner'
import type { Keyed } from './triggers'
import { sameEmoji } from '../../reaction_key'
import * as views from './views'
import { b64u, canonicalBytes, randomBytes } from '../canonical'
import { shownReaction, type MsgContent } from '../content'
import { serverWire, type EventRecord } from '../db'
import { hookName } from '../hooks'
import {
  OUT_EVENTS,
  OUT_HOOKS_PER_ROOM,
  outHookOf,
  roomOutHooks,
  type OutEvent,
  type OutUser,
  type RoomOutHook,
} from '../out_hooks'
import { readPurge } from '../purge'
import type { ServerCtx } from './context'
import { HOOKS_CANT_TEXT, HOOK_UNKNOWN_TEXT, managesHooks } from './hooks'
import { ServerError } from './types'

// A room's outgoing webhooks: who manages webhooks writes the `hook_out` register; the keeper's
// devices hand what happens in the room to their own instance, which sends it on.

const NAME_TEXT = 'Webhook name must be 1 to 80 characters'
const EVENTS_TEXT = 'Choose at least one event'

function manager(cx: ServerCtx, room: string) {
  const s = cx.sumOf(room)
  if (!managesHooks(cx, room)) throw new ServerError(HOOKS_CANT_TEXT)
  if ((s.members[cx.me]?.timeoutUntil ?? -Infinity) > cx.clock.now())
    throw new ServerError("You're timed out in this server")
  return s
}

const chosen = (events: readonly string[]) => {
  const list = OUT_EVENTS.filter(e => events.includes(e))
  if (!list.length) throw new ServerError(EVENTS_TEXT)
  return list
}

// A new outgoing webhook we keep. Returns its id.
export async function createOutHook(
  cx: ServerCtx,
  room: string,
  hook: { name: string; events: string[] }
) {
  if (!hookName(hook.name)) throw new ServerError(NAME_TEXT)
  const events = chosen(hook.events)
  const id = b64u(randomBytes(16))
  await cx.locked(room, async () => {
    manager(cx, room)
    if (roomOutHooks(cx.sumOf(room).hooksOut).length >= OUT_HOOKS_PER_ROOM)
      throw new ServerError('This server has the most outgoing webhooks it can have')
    await cx.emitNow(room, 'hook_out', () => ({
      id,
      name: hook.name.trim(),
      events,
      keeper: cx.me,
    }))
    if (!cx.sumOf(room).hooksOut[id]) throw new ServerError("Couldn't make the webhook")
  })
  return id
}

// Renames a webhook or changes its events, makes us its keeper, or removes it. What the write
// does not name stays as it is.
export async function changeOutHook(
  cx: ServerCtx,
  room: string,
  id: string,
  change: { name: string; events: string[] } | { takeOver: true } | { remove: true }
) {
  await cx.locked(room, async () => {
    const s = manager(cx, room)
    const raw = s.hooksOut[id]
    if (!raw || !outHookOf(raw)) throw new ServerError(HOOK_UNKNOWN_TEXT)
    if ('remove' in change) {
      await cx.emitNow(room, 'hook_out', () => ({ ...raw, gone: true }))
      return
    }
    if ('takeOver' in change) {
      await cx.emitNow(room, 'hook_out', () => ({ ...raw, keeper: cx.me }))
      return
    }
    if (!hookName(change.name)) throw new ServerError(NAME_TEXT)
    const events = chosen(change.events)
    await cx.emitNow(room, 'hook_out', () => ({ ...raw, name: change.name.trim(), events }))
  })
}

export function outHooksOf(cx: ServerCtx, room: string): RoomOutHook[] {
  return roomOutHooks(cx.sumOf(room).hooksOut)
}

// The events the webhooks we keep in a room send, when we may still keep them.
function wanted(cx: ServerCtx, room: string): ReadonlySet<string> {
  const mine = outHooksOf(cx, room).filter(h => h.keeper === cx.me)
  if (!mine.length || !managesHooks(cx, room)) return new Set()
  return new Set(mine.flatMap(h => h.events))
}

const seconds = (ms: number) => Math.floor(ms / 1000)

const LEFT: Record<string, { kicked: boolean; banned: boolean }> = {
  leave: { kicked: false, banned: false },
  kick: { kicked: true, banned: false },
  ban: { kicked: false, banned: true },
}

// What stored records say, as our instance takes it: only what shows here, and only the kinds
// some webhook we keep sends.
export async function eventsOf(
  cx: ServerCtx,
  room: string,
  recs: readonly EventRecord[],
  want: ReadonlySet<string>
): Promise<OutEvent[]> {
  const user = (ik: string): OutUser => ({ username: ik, display_name: cx.nameOf(ik, room) })
  const content = recs.filter(r => r.layer === 'c' && !r.redacted && !r.purged)
  const shown = content.length
    ? await cx.host.display(
        room,
        content.map(r => r.id)
      )
    : []
  const hidden = new Set(content.filter((_, i) => shown[i]?.hidden).map(r => r.id))
  const message = async (r: EventRecord, body?: string, edited?: number) => {
    const c = serverWire(r).c as MsgContent | null
    if (r.type !== 'msg' || !c || !r.chan || r.redacted || r.purged || r.disappearAt !== undefined)
      return null
    return {
      id: r.id,
      channel_id: r.chan,
      thread_root_id: r.thread ?? null,
      author: user(r.sender),
      content: body ?? c.body,
      created_at: seconds(r.effTs),
      edited_at: edited === undefined ? null : seconds(edited),
    }
  }
  const target = async (r: EventRecord) => {
    const t = r.target ? await cx.db.get('events', r.target) : undefined
    return t && t.room === room && t.type === 'msg' && t.chan && t.disappearAt === undefined
      ? t
      : null
  }
  const out: OutEvent[] = []
  const push = (e: OutEvent) => {
    if (want.has(e.type)) out.push(e)
  }
  for (const r of recs) {
    if (r.layer !== 'c') {
      if (r.aseq === undefined) continue
      const c = serverWire(r).c
      if (r.type === 'join') push({ id: r.id, type: 'member.joined', user: user(r.sender) })
      const left = LEFT[r.type]
      const who = r.type === 'leave' ? r.sender : c?.to
      if (left && typeof who === 'string')
        push({ id: r.id, type: 'member.left', user: user(who), ...left })
      continue
    }
    if (hidden.has(r.id) || r.redacted || r.purged || r.disappearAt !== undefined) continue
    const c = serverWire(r).c
    if (!c) continue
    if (r.type === 'msg') {
      const m = await message(r)
      if (m) push({ id: r.id, type: 'message.created', message: m })
    } else if (r.type === 'edit' && typeof c.body === 'string') {
      const t = await target(r)
      const m = t && t.sender === r.sender ? await message(t, c.body, r.effTs) : null
      if (m) push({ id: r.id, type: 'message.updated', message: m })
    } else if (r.type === 'redact') {
      const t = await target(r)
      if (t?.chan)
        push({
          id: r.id,
          type: 'message.deleted',
          channel_id: t.chan,
          thread_root_id: t.thread ?? null,
          ids: [t.id],
        })
    } else if (r.type === 'purge' && r.chan) {
      const ids = [...(readPurge(c)?.ids ?? [])]
      if (ids.length)
        push({ id: r.id, type: 'message.deleted', channel_id: r.chan, thread_root_id: null, ids })
    } else if (r.type === 'react' && typeof c.on === 'boolean' && shownReaction(c)) {
      const t = await target(r)
      if (!t?.chan || t.chan !== r.chan || typeof c.key !== 'string') continue
      const type = c.on ? 'reaction.added' : 'reaction.removed'
      if (!want.has(type)) continue
      const [row] = await views.rows(cx, room, [t])
      const emoji = c.key
      push({
        id: r.id,
        type,
        message_id: t.id,
        channel_id: t.chan,
        thread_root_id: t.thread ?? null,
        emoji,
        user: user(r.sender),
        count: row?.reactions.find(x => sameEmoji(x.key, emoji))?.count ?? 0,
      })
    } else if (r.type === 'poll_state' && c.open === false) {
      const t = await target(r)
      const m = t ? await message(t) : null
      if (m) push({ id: r.id, type: 'poll.ended', message: m })
    }
  }
  return out
}

// Records stored just now: what the webhooks we keep send of them goes to whoever listens.
export function noteStored(cx: ServerCtx, room: string, recs: readonly EventRecord[]) {
  const tell = cx.deps.roomEvents
  if (!tell || !recs.length || cx.sumOf(room).upgraded) return
  const want = wanted(cx, room)
  if (!want.size) return
  void eventsOf(cx, room, recs, want).then(
    events => {
      if (events.length) tell(room, events)
    },
    () => {}
  )
}

// A keeper handles a targeted action on its own device, even if another runner has already
// carried out the other actions. Multiple devices derive the same id for the instance queue.
export const webhookActions = (body: Record<string, unknown>) =>
  (Array.isArray(body.actions) ? body.actions : []).flatMap(a =>
    isRecord(a) &&
    a.type === 'webhook_out' &&
    typeof a.hook === 'string' &&
    typeof a.aid === 'string'
      ? [{ hook: a.hook, aid: a.aid }]
      : []
  )

export async function sendAutomation(
  cx: ServerCtx,
  room: string,
  doc: Held<AutoDoc>,
  e: Keyed,
  action: { hook: string; aid: string }
): Promise<Carried> {
  const id = b64u(
    await digest(canonicalBytes(['automation.action', room, doc.doc.id, e.key, action.aid]))
  )
  const s = cx.sumOf(room)
  const hook = outHookOf(s.hooksOut[action.hook])
  if (!hook || !hook.events.includes('automation.action') || hook.keeper !== cx.me) return 'skipped'
  const { channel, message, author, at, kind } = e.event
  // Never reflect an incoming webhook or an automation post into the outgoing queue.
  if (author?.kind === 'webhook' || author?.kind === 'automation') return 'skipped'
  if (!cx.deps.roomEvents || s.upgraded || cx.readOnly(room)) return 'refused'
  for (const ik of [cx.me, doc.author]) {
    if (
      membershipOf(s, ik) !== 'join' ||
      !can(s, ik, hookManagerBits(s.rules)) ||
      timedOut(s, ik, cx.clock.now()) ||
      (channel && !canView(chanFactsOf(s), ik, channel))
    )
      return 'refused'
  }
  cx.deps.roomEvents(room, [
    {
      id,
      type: 'automation.action',
      destination: hook.id,
      automation_id: doc.doc.id,
      trigger: kind,
      at,
      ...(channel ? { channel_id: channel } : {}),
      ...(message ? { message_id: message } : {}),
    },
  ])
  return 'done'
}
