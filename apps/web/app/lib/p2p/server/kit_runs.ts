import { renderTemplate, type AutoEvent } from '../../automation'
import { isRecord } from '../../bytes'
import { canView } from '../acl/rules'
import type { Summary } from '../acl/summary'
import { viaOf } from '../automation_via'
import { getEvents } from '../dag'
import { serverWire, type EventRecord } from '../db'
import { chanFactsOf, channelOf } from '../state'
import type { ServerCtx } from './context'
import { edit, redact, send } from './messages'
import { mayPost, roomName, slotField, varsOf } from './post_runs'
import type { Carried } from './runner'

// The starboard and sticky kits on a P2P server, carried out by the runner of an event. A
// starboard reposts a message of its source channels into its channel once enough members reacted
// with its emoji (the author's own only with `self_star`), as a runner post whose slot names the
// message, so readers keep one; it says the count and quotes the start of the message, and the
// runner that posted it changes the count later, at most every `STAR_EDIT_EVERY_MS`. Messages of
// the starboard channel, runner posts and thread replies are never reposted. A sticky posts its
// text again at the bottom of its channel once `every` messages came after its last post and
// `min_seconds` passed; the post before goes when this device posted it.

export const STAR_EDIT_EVERY_MS = 10_000
const LOOK_BACK = 200
const QUOTE = 200

export type KitKind = 'repost' | 'sticky'

export interface KitAction {
  aid: string
  kind: KitKind
}

export const kitActions = (body: Record<string, unknown>): KitAction[] =>
  (Array.isArray(body.actions) ? body.actions : []).flatMap(a =>
    isRecord(a) && typeof a.aid === 'string' && (a.type === 'repost' || a.type === 'sticky')
      ? [{ aid: a.aid, kind: a.type as KitKind }]
      : []
  )

const num = (v: unknown, or: number) => (typeof v === 'number' && Number.isFinite(v) ? v : or)

interface Starboard {
  emoji: string
  threshold: number
  channel: string
  selfStar: boolean
}

interface Sticky {
  channel: string
  text: string
  every: number
  minSeconds: number
}

const starboardOf = (body: Record<string, unknown>): Starboard | null => {
  const k = body.kit
  if (!isRecord(k) || k.kit !== 'starboard' || typeof k.channel !== 'string') return null
  return {
    emoji: typeof k.emoji === 'string' ? k.emoji : '⭐',
    threshold: num(k.threshold, 3),
    channel: k.channel,
    selfStar: k.self_star === true,
  }
}

const stickyOf = (body: Record<string, unknown>): Sticky | null => {
  const k = body.kit
  if (!isRecord(k) || k.kit !== 'sticky' || typeof k.channel !== 'string') return null
  return {
    channel: k.channel,
    text: typeof k.text === 'string' ? k.text : '',
    every: num(k.every, 5),
    minSeconds: num(k.min_seconds, 30),
  }
}

// One event of a doc, as its runners see it.
export interface KitRun {
  s: Summary
  author: string
  me: string
  doc: string
  body: Record<string, unknown>
  event: AutoEvent
}

const contentOf = (r: EventRecord): Record<string, unknown> => {
  const c = serverWire(r).c
  return isRecord(c) ? c : {}
}

// Whether the author and this runner may both carry out `a`: post in the kit's channel, and for a
// starboard view the channel the event happened in.
export const mayCarryKit = (r: KitRun, a: KitAction): boolean => {
  if (a.kind === 'sticky') {
    const kit = stickyOf(r.body)
    return (
      !!kit &&
      !!channelOf(r.s, kit.channel) &&
      mayPost(r.s, r.author, r.me, 'send_message', kit.channel)
    )
  }
  const kit = starboardOf(r.body)
  const from = r.event.channel
  if (!kit || !from || !channelOf(r.s, kit.channel)) return false
  const facts = chanFactsOf(r.s)
  return (
    [r.author, r.me].every(ik => canView(facts, ik, from)) &&
    mayPost(r.s, r.author, r.me, 'send_message', kit.channel)
  )
}

// The members whose star on `message` is on now, by their latest reaction.
async function stars(
  cx: ServerCtx,
  room: string,
  message: string,
  emoji: string,
  author: string,
  self: boolean
) {
  const on = await cx.db.getAllFromIndex('events', 'room_target', [room, message])
  const latest = new Map<string, EventRecord>()
  for (const e of on) {
    if (e.type !== 'react' || contentOf(e).key !== emoji) continue
    const was = latest.get(e.sender)
    if (!was || was.sortKey < e.sortKey) latest.set(e.sender, e)
  }
  return [...latest].filter(([ik, e]) => contentOf(e).on === true && (self || ik !== author)).length
}

// The newest message of `ch` held here, within `LOOK_BACK`, that `pick` takes.
async function newest(cx: ServerCtx, room: string, ch: string, pick: (r: EventRecord) => boolean) {
  const range = IDBKeyRange.bound([room, ch, ''], [room, ch, '￿'])
  let cursor = await cx.db
    .transaction('events')
    .store.index('room_chan_sort')
    .openCursor(range, 'prev')
  for (let n = 0; cursor && n < LOOK_BACK; n++) {
    if (cursor.value.type === 'msg' && pick(cursor.value)) return cursor.value
    cursor = await cursor.continue()
  }
  return null
}

const posted = (r: KitRun, slot: string) => (rec: EventRecord) => {
  const c = contentOf(rec)
  return viaOf(c) === r.doc && slotField(c) === slot && !rec.redacted && !rec.purged
}

interface Plan {
  // What to post, or to put in the post this device made; null when nothing is due.
  text: string | null
  // The post there is already.
  have: EventRecord | null
  slot: string
  channel: string
}

const edited = new WeakMap<object, Map<string, number>>()

async function repostPlan(cx: ServerCtx, room: string, r: KitRun): Promise<Plan | null> {
  const kit = starboardOf(r.body)
  const source = r.event.message
  const from = r.event.channel
  if (!kit || !source || !from || from === kit.channel) return null
  const [rec] = await getEvents(cx.db, room, [source])
  if (!rec || rec.type !== 'msg' || rec.thread || rec.redacted || rec.purged) return null
  const c = contentOf(rec)
  if (viaOf(c) !== null) return null
  const count = await stars(cx, room, source, kit.emoji, rec.sender, kit.selfStar)
  const slot = `${r.doc}:star:${source}`
  const have = await newest(cx, room, kit.channel, posted(r, slot))
  const name = channelOf(r.s, from)?.name ?? ''
  const body = typeof c.body === 'string' ? c.body : ''
  const quote = body.length > QUOTE ? `${body.slice(0, QUOTE)}…` : body
  const text = `${kit.emoji} ${count} in #${name}\n> ${quote.replaceAll('\n', '\n> ')}`
  if (!have && count < kit.threshold) return { text: null, have, slot, channel: kit.channel }
  return { text, have, slot, channel: kit.channel }
}

async function stickyPlan(cx: ServerCtx, room: string, r: KitRun): Promise<Plan | null> {
  const kit = stickyOf(r.body)
  if (!kit || r.event.channel !== kit.channel) return null
  const slotted = (rec: EventRecord) => {
    const c = contentOf(rec)
    const slot = slotField(c)
    return viaOf(c) === r.doc && !!slot && slot.startsWith(`${r.doc}:sticky:`) && !rec.redacted
  }
  const last = await newest(cx, room, kit.channel, slotted)
  const slot = `${r.doc}:sticky:${last?.id ?? 'first'}`
  if (last) {
    let came = 0
    await newest(cx, room, kit.channel, rec => {
      if (rec.id === last.id) return true
      if (!rec.thread && viaOf(contentOf(rec)) === null) came += 1
      return false
    })
    const since = cx.clock.now() - serverWire(last).ev.ts
    if (came < kit.every || since < kit.minSeconds * 1000)
      return { text: null, have: last, slot, channel: kit.channel }
  }
  const text = renderTemplate(
    kit.text,
    varsOf(r.s, ik => cx.nameOf(ik, room), roomName(cx, room), r.event.member?.name)
  )
  return { text, have: last, slot, channel: kit.channel }
}

const planOf = (cx: ServerCtx, room: string, r: KitRun, a: KitAction) =>
  a.kind === 'repost' ? repostPlan(cx, room, r) : stickyPlan(cx, room, r)

// Whether nothing is left to do for `a`: no repost due or the one there says the count, no
// sticky due.
export async function kitDone(cx: ServerCtx, room: string, r: KitRun, a: KitAction) {
  const plan = await planOf(cx, room, r, a)
  if (!plan || plan.text === null) return true
  if (a.kind === 'sticky') return false
  return !!plan.have && contentOf(plan.have).body === plan.text
}

// Carries out `a` for doc `r.doc` on this device.
export async function carryKit(
  cx: ServerCtx,
  room: string,
  r: KitRun,
  a: KitAction
): Promise<Carried> {
  if (!mayCarryKit(r, a)) return 'refused'
  const plan = await planOf(cx, room, r, a)
  if (!plan || plan.text === null) return 'skipped'
  const auto = { via: r.doc, slot: plan.slot }
  try {
    if (a.kind === 'repost') {
      if (!plan.have) {
        await send(cx, room, { ch: plan.channel, body: plan.text, auto })
        return 'done'
      }
      if (plan.have.sender !== cx.me || contentOf(plan.have).body === plan.text) return 'skipped'
      let times = edited.get(cx)
      if (!times) edited.set(cx, (times = new Map()))
      const at = times.get(plan.have.id) ?? -Infinity
      if (cx.clock.now() - at < STAR_EDIT_EVERY_MS) return 'skipped'
      times.set(plan.have.id, cx.clock.now())
      await edit(cx, room, plan.have.id, plan.text)
      return 'done'
    }
    await send(cx, room, { ch: plan.channel, body: plan.text, auto })
    if (plan.have && plan.have.sender === cx.me) await redact(cx, room, plan.have.id, r.doc)
  } catch {
    return 'failed'
  }
  return 'done'
}
