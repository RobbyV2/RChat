import { renderTemplate, type AutoEvent } from '../../automation'
import { giveawayButtons } from '../../giveaway'
import { giveawayOf, giveawayText } from './giveaway_runs'
import { placeShareUrl } from '../../message_links'
import { isRecord } from '../../bytes'
import { bit, toWire } from '../../perms'
import { canView, rulesOf, SEND, VIEW } from '../acl/rules'
import { mayRunHere, needsOf } from '../automation_runner'
import type { Summary } from '../acl/summary'
import type { Docs } from '../automation_docs'
import { viaOf } from '../automation_via'
import { getEvents } from '../dag'
import { serverWire, type EventRecord } from '../db'
import { chanFactsOf, channelOf, permsOf, rankOf } from '../state'
import { addChannelIn } from './categories'
import type { ServerCtx } from './context'
import { setOverwrite } from './emit'
import { edit, redact, send } from './messages'
import { believedDoc, mayPost, slotField, varsOf } from './post_runs'
import type { Carried } from './runner'

// The starboard, sticky and tickets kits on a P2P server, carried out by the runner of an event. A
// starboard reposts a message of its source channels into its channel once enough members reacted
// with its emoji (the author's own only with `self_star`), as a runner post whose slot names the
// message, so readers keep one; it says the count and links the message, and the runner that
// posted it changes the count later, at most every `STAR_EDIT_EVERY_MS`. Messages of the
// starboard channel, runner posts and thread replies are never reposted. A sticky posts its
// text again at the bottom of its channel once `every` messages came after its last post and
// `min_seconds` passed; the post before goes when this device posted it. A ticket press makes a
// channel in the kit's category that only the presser and the staff roles see, named with the next
// number, and posts the intro there; the intro's slot names the opener and the press, so the
// tickets of a doc are its intros in that category.

export const STAR_EDIT_EVERY_MS = 10_000
const LOOK_BACK = 200

export type KitKind = 'repost' | 'sticky' | 'open_ticket' | 'post_giveaway'

export interface KitAction {
  aid: string
  kind: KitKind
}

export const kitActions = (body: Record<string, unknown>): KitAction[] =>
  (Array.isArray(body.actions) ? body.actions : []).flatMap(a =>
    isRecord(a) &&
    typeof a.aid === 'string' &&
    (a.type === 'repost' ||
      a.type === 'sticky' ||
      a.type === 'open_ticket' ||
      a.type === 'post_giveaway')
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

export interface Tickets {
  category: string
  staffRoles: string[]
  name: string
  maxOpen: number
  intro: string
}

export const ticketsOf = (body: Record<string, unknown>): Tickets | null => {
  const k = body.kit
  if (!isRecord(k) || k.kit !== 'tickets' || typeof k.category !== 'string') return null
  return {
    category: k.category,
    staffRoles: Array.isArray(k.staff_roles)
      ? k.staff_roles.filter((r): r is string => typeof r === 'string')
      : [],
    name: typeof k.name === 'string' ? k.name : 'ticket-{count}',
    maxOpen: num(k.max_open_per_member, 3),
    intro: typeof k.intro === 'string' ? k.intro : '',
  }
}

// One event of a doc, as its runners see it.
export interface KitRun {
  s: Summary
  docs: Docs
  author: string
  me: string
  doc: string
  body: Record<string, unknown>
  event: AutoEvent
  eventKey: string
}

const contentOf = (r: EventRecord): Record<string, unknown> => {
  const c = serverWire(r).c
  return isRecord(c) ? c : {}
}

// Whether the author and this runner may both carry out `a`: post in the kit's channel, and for a
// starboard view the channel the event happened in.
export const mayCarryKit = (r: KitRun, a: KitAction): boolean => {
  if (a.kind === 'post_giveaway') {
    const kit = giveawayOf(r.body)
    return (
      !!kit &&
      !!channelOf(r.s, kit.channel) &&
      mayPost(r.s, r.author, r.me, 'send_message', kit.channel)
    )
  }
  if (a.kind === 'open_ticket') {
    const kit = ticketsOf(r.body)
    return (
      !!kit &&
      !!r.s.categories[kit.category] &&
      !!r.event.member?.name &&
      opensTickets(r.s, r.author, r.me)
    )
  }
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

// The first message of channel `ch`.
async function firstMessage(cx: ServerCtx, room: string, ch: string) {
  const range = IDBKeyRange.bound([room, ch, ''], [room, ch, '\uffff'])
  let cursor = await cx.db.transaction('events').store.index('room_chan_sort').openCursor(range)
  while (cursor) {
    if (cursor.value.type === 'msg') return cursor.value
    cursor = await cursor.continue()
  }
  return null
}

// Whether `sender` may have opened a ticket for doc author `author`: both hold what opening one
// needs, as a runner of the doc must.
const opensTickets = (s: Summary, author: string, sender: string) => {
  const needs = needsOf('open_ticket', s.rules)
  return (
    needs !== null &&
    mayRunHere(
      { bits: permsOf(s, author), rank: rankOf(s, author) },
      { bits: permsOf(s, sender), rank: rankOf(s, sender) },
      needs,
      rulesOf(s.rules)
    )
  )
}

// Whether `rec` is a post this device believes the runner of `r.doc` made.
const ours = (r: KitRun, rec: EventRecord) => believedDoc(r.s, r.docs, rec)?.doc.id === r.doc

const posted = (r: KitRun, slot: string) => (rec: EventRecord) =>
  slotField(contentOf(rec)) === slot && !rec.redacted && !rec.purged && ours(r, rec)

interface Plan {
  // What to post, or to put in the post this device made; null when nothing is due.
  text: string | null
  // The post there is already.
  have: EventRecord | null
  slot: string
  channel: string
}

const edited = new WeakMap<object, Map<string, number>>()

async function giveawayPlan(
  cx: ServerCtx,
  room: string,
  r: KitRun,
  aid: string
): Promise<Plan | null> {
  const kit = giveawayOf(r.body)
  const held = r.docs.autos.find(a => a.doc.id === r.doc)
  if (!kit || !held || kit.endsAt * 1000 <= cx.clock.now()) return null
  const slot = `${r.doc}:giveaway:${held.event}:${r.eventKey}:${aid}`
  const have = await newest(cx, room, kit.channel, posted(r, slot))
  return { text: have ? null : giveawayText(kit), have, slot, channel: kit.channel }
}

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
  const href = placeShareUrl('', { kind: 'peer', room, ch: from, event: source })
  const text = `${kit.emoji} ${count} ${href}`
  if (!have && count < kit.threshold) return { text: null, have, slot, channel: kit.channel }
  return { text, have, slot, channel: kit.channel }
}

async function stickyPlan(cx: ServerCtx, room: string, r: KitRun): Promise<Plan | null> {
  const kit = stickyOf(r.body)
  if (!kit || r.event.channel !== kit.channel) return null
  const slotted = (rec: EventRecord) =>
    !!slotField(contentOf(rec))?.startsWith(`${r.doc}:sticky:`) && !rec.redacted && ours(r, rec)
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
  const text = renderTemplate(kit.text, varsOf(cx, room, r.s, r.event, r.body.tz, kit.channel))
  return { text, have: last, slot, channel: kit.channel }
}

// A ticket of a doc: the first message of its channel is the doc's intro, posted by a member who
// may run the doc, whose slot names the opener and the press.
export interface TicketIntro {
  ch: string
  slot: string
  opener: string
  at: number
}

// The tickets of doc `doc` by `author` in the channels of `category`, oldest first.
export async function ticketIntros(
  cx: ServerCtx,
  room: string,
  s: Summary,
  doc: { id: string; author: string },
  category: string
): Promise<TicketIntro[]> {
  const head = `${doc.id}:ticket:`
  const out: TicketIntro[] = []
  for (const [ch, c] of Object.entries(s.chcats)) {
    if (c.cat !== category) continue
    const intro = await firstMessage(cx, room, ch)
    const x = intro ? contentOf(intro) : null
    if (
      !intro ||
      !x ||
      viaOf(x) !== doc.id ||
      !slotField(x)?.startsWith(head) ||
      !opensTickets(s, doc.author, intro.sender)
    )
      continue
    const slot = slotField(contentOf(intro)) as string
    out.push({ ch, slot, opener: slot.slice(head.length).split(':')[0], at: intro.effTs })
  }
  return out.sort((a, b) => a.at - b.at || (a.ch < b.ch ? -1 : 1))
}

async function ticketPlan(cx: ServerCtx, room: string, r: KitRun): Promise<Plan | null> {
  const kit = ticketsOf(r.body)
  const opener = r.event.member?.name
  if (!kit || !opener) return null
  const slot = `${r.doc}:ticket:${opener}:${r.eventKey.split('\n').slice(1).join('/')}`
  const intros = await ticketIntros(cx, room, r.s, { id: r.doc, author: r.author }, kit.category)
  const have = intros.find(i => i.slot === slot)
  if (have) return { text: null, have: null, slot, channel: have.ch }
  const mine = intros.filter(i => !!channelOf(r.s, i.ch) && i.opener === opener).length
  if (mine >= kit.maxOpen) return { text: null, have: null, slot, channel: '' }
  const number = String(intros.length + 1).padStart(4, '0')
  return { text: kit.intro, have: null, slot, channel: kit.name.replace('{count}', number) }
}

const planOf = (cx: ServerCtx, room: string, r: KitRun, a: KitAction) =>
  a.kind === 'repost'
    ? repostPlan(cx, room, r)
    : a.kind === 'sticky'
      ? stickyPlan(cx, room, r)
      : a.kind === 'open_ticket'
        ? ticketPlan(cx, room, r)
        : giveawayPlan(cx, room, r, a.aid)

// Whether nothing is left to do for `a`: no repost due or the one there says the count, no
// sticky due.
export async function kitDone(cx: ServerCtx, room: string, r: KitRun, a: KitAction) {
  const plan = await planOf(cx, room, r, a)
  if (!plan || plan.text === null) return true
  if (a.kind === 'sticky' || a.kind === 'open_ticket') return false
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
    if (a.kind === 'open_ticket') {
      const kit = ticketsOf(r.body) as Tickets
      const opener = r.event.member?.name as string
      const allow = VIEW | SEND | toWire(bit('ReadHistory'), rulesOf(r.s.rules))
      const ch = await addChannelIn(cx, room, plan.channel, kit.category, { restrictView: true })
      await setOverwrite(cx, room, ch, `u:${opener}`, allow, 0, undefined, r.doc)
      for (const role of kit.staffRoles)
        if (r.s.roles[role])
          await setOverwrite(cx, room, ch, `r:${role}`, allow, 0, undefined, r.doc)
      await send(cx, room, { ch, body: plan.text, auto })
      return 'done'
    }
    if (a.kind === 'post_giveaway') {
      await send(cx, room, {
        ch: plan.channel,
        body: plan.text,
        auto,
        components: giveawayButtons,
      })
      return 'done'
    }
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
