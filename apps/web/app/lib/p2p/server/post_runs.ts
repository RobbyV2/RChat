import {
  card,
  levelOf,
  collapseSlots,
  renderTemplate,
  topoOrder,
  zoneOffsets,
  type AutoEvent,
} from '../../automation'
import { placeShareUrl } from '../../message_links'
import { isRecord } from '../../bytes'
import { canSend, canView, mayPin, SEND, type Rank } from '../acl/rules'
import type { Summary } from '../acl/summary'
import type { AutoDoc, Docs, Held } from '../automation_docs'
import { mayRun, type Standing } from '../automation_runner'
import { viaOf } from '../automation_via'
import { serverWire, type EventRecord } from '../db'
import { chanFactsOf, channelOf, membersOf, nameOf, permsOf, rankOf } from '../state'
import { assembled, memberRole, waits } from './admission'
import type { ServerCtx } from './context'
import { pin, react, send } from './messages'
import { cardDone, carryCard, type CardRef } from './card_posts'
import { managesHere, type Carried } from './runner'

// The posts of an automation doc as its runners make them and its readers show them. A runner
// posts within the doc author's rights and its own, each post saying which doc it ran (`via`)
// and for which event and action (`slot`). A reader collapses the posts of one slot to the first,
// among posts whose poster may run the doc there, and shows that one as the automation's; a post
// from anyone else stays its poster's own and hides nothing.

export type PostKind = 'send_message' | 'reply' | 'start_thread' | 'react' | 'pin' | 'log' | 'alert'

export interface PostAction {
  aid: string
  kind: PostKind
  text: string
  // The channel a `send_message` names; the event's otherwise.
  channel: string | null
  emojis: string[]
}

// The most emojis one `react` adds.
const REACTIONS_MAX = 3
// How far back in a channel a runner looks for a post of its slot.
const LOOK_BACK = 200

const POSTS: readonly string[] = [
  'send_message',
  'reply',
  'start_thread',
  'react',
  'pin',
  'log',
  'alert',
]
// Cards a doc posts in the channel it names, as a message.
const CARDS: readonly string[] = ['log', 'alert']

const textOf = (a: Record<string, unknown>) =>
  typeof a.text === 'string' ? a.text : typeof a.name === 'string' ? a.name : ''

// The posting actions of a doc.
export const postActions = (body: Record<string, unknown>): PostAction[] =>
  (Array.isArray(body.actions) ? body.actions : []).flatMap(a => {
    if (!isRecord(a) || typeof a.aid !== 'string' || typeof a.type !== 'string') return []
    if (!POSTS.includes(a.type)) return []
    const named = isRecord(a.channel)
      ? a.channel.channel
      : CARDS.includes(a.type)
        ? a.channel
        : undefined
    return [
      {
        aid: a.aid,
        kind: a.type as PostKind,
        text: textOf(a),
        channel: typeof named === 'string' && named ? named : null,
        emojis: Array.isArray(a.emojis)
          ? a.emojis.filter((e): e is string => typeof e === 'string').slice(0, REACTIONS_MAX)
          : [],
      },
    ]
  })

const MEMBER_TRIGGERS: readonly string[] = ['member_admitted', 'member_left']

// Whether every reader shows the doc's message by itself (a welcome or leave message), so no
// runner posts it: a member trigger, no conditions and one `send_message`.
export const rendersLocally = (body: Record<string, unknown>) => {
  const { trigger, actions, conditions } = body
  return (
    isRecord(trigger) &&
    typeof trigger.type === 'string' &&
    MEMBER_TRIGGERS.includes(trigger.type) &&
    !(Array.isArray(conditions) && conditions.length > 0) &&
    Array.isArray(actions) &&
    actions.length === 1 &&
    isRecord(actions[0]) &&
    actions[0].type === 'send_message'
  )
}

// The slot of one action's post for one event: the doc, the event and the action, alike on
// every device.
export const slotOf = (doc: string, eventKey: string, aid: string) =>
  `${doc}:${eventKey.split('\n').slice(1).join('/')}:${aid}`

const standingOf = (s: Summary, ik: string): Standing => ({
  bits: permsOf(s, ik),
  rank: rankOf(s, ik),
})

// A post acts on nobody: every author and runner outranks its target.
const NOBODY = { rank: [-Infinity, ''] as Rank }

// Whether `poster` may make a post of `kind` for a doc of `author` in channel `ch`: the poster
// may run automations here, both may send there (pin there, for a pin) and both hold what it
// needs (`mayRun`).
export const mayPost = (s: Summary, author: string, poster: string, kind: string, ch: string) => {
  const F = chanFactsOf(s)
  const both = (ok: (ik: string) => boolean) => ok(author) && ok(poster)
  const where =
    kind === 'pin'
      ? both(ik => canView(F, ik, ch) && mayPin(F, ik, ch))
      : kind === 'react'
        ? both(ik => canView(F, ik, ch))
        : both(ik => canSend(F, ik, ch))
  const needs = kind === 'react' || kind === 'pin' ? 0 : SEND
  return (
    managesHere(s, poster) &&
    where &&
    mayRun(
      standingOf(s, author),
      standingOf(s, poster),
      needs,
      NOBODY,
      undefined,
      s.rules ?? undefined
    )
  )
}

const contentOf = (r: EventRecord): Record<string, unknown> => {
  const c = serverWire(r).c
  return isRecord(c) ? c : {}
}

export const slotField = (c: Record<string, unknown>) =>
  typeof c.slot === 'string' && c.slot.length <= 512 ? c.slot : null

// The kind of post a message is, by what it carries.
const postKind = (c: Record<string, unknown>) =>
  typeof c.reply === 'string'
    ? 'reply'
    : typeof c.thread === 'string'
      ? 'start_thread'
      : 'send_message'

// Whether a kit of the doc posts in `ch`: a starboard or a sticky in its channel, tickets in the
// channels of their category, a role panel where its `post_panel` names, or a giveaway.
const kitPostsIn = (s: Summary, body: Record<string, unknown>, ch: string) => {
  const k = body.kit
  const acts = (Array.isArray(body.actions) ? body.actions : []).filter(isRecord)
  if (!isRecord(k)) return false
  if (k.kit === 'role_panel') return acts.some(a => a.type === 'post_panel' && a.channel === ch)
  if (k.kit === 'tickets')
    return s.chcats[ch]?.cat === k.category && acts.some(a => a.type === 'open_ticket')
  if (k.kit === 'giveaway') return k.channel === ch && acts.some(a => a.type === 'post_giveaway')
  return (
    (k.kit === 'starboard' || k.kit === 'sticky') &&
    k.channel === ch &&
    acts.some(a => a.type === 'repost' || a.type === 'sticky')
  )
}

// The doc a message says a runner posted it for, when this device believes it: the doc is live
// here, has an action the post can be, the slot is the doc's, and its author and the poster
// may both make it.
export const believedDoc = (s: Summary, docs: Docs, r: EventRecord): Held<AutoDoc> | null => {
  if (r.type !== 'msg' || !r.chan) return null
  const c = contentOf(r)
  const via = viaOf(c)
  const slot = slotField(c)
  if (via === null) return null
  if (slot !== null && !slot.startsWith(`${via}:`)) return null
  const held = docs.autos.find(a => a.doc.id === via)
  if (!held || held.doc.gone) return null
  const kind = postKind(c)
  const fits =
    postActions(held.doc.body).some(
      a =>
        (a.kind === kind ||
          (kind === 'reply' && a.kind === 'send_message') ||
          (kind === 'send_message' && CARDS.includes(a.kind))) &&
        (a.channel === null || a.channel === r.chan)
    ) ||
    (kind === 'send_message' && kitPostsIn(s, held.doc.body, r.chan))
  return fits && mayPost(s, held.author, r.sender, kind, r.chan) ? held : null
}

const docName = (held: Held<AutoDoc>) => {
  const name = held.doc.body.name
  return typeof name === 'string' && name.trim() ? name : held.doc.id
}

// What a reader shows of the runner posts among `recs`: the ids hidden as later copies of a
// slot, and the automation's name of each post it believes, the posts ordered by `deps` (each
// one's parents, chain_order.ts). Shared rules must be ready.
export function readPosts(
  s: Summary,
  docs: Docs,
  recs: readonly EventRecord[],
  deps: ReadonlyMap<string, readonly string[]>
) {
  const claimed = recs.filter(r => r.type === 'msg' && viaOf(contentOf(r)) !== null)
  const named = new Map<string, { auto: string; autoId: string }>()
  const hidden = new Set<string>()
  if (!claimed.length) return { hidden, named }
  const held = new Map(claimed.map(r => [r.id, believedDoc(s, docs, r)]))
  const order = topoOrder(
    claimed.map(r => ({ id: r.id, deps: [...(deps.get(r.id) ?? serverWire(r).ev.prev ?? [])] }))
  )
  const pos = new Map(order.map((id, i) => [id, i]))
  const out = collapseSlots(
    claimed.map(r => {
      const c = contentOf(r)
      return {
        id: r.id,
        author: r.sender,
        pos: pos.get(r.id) ?? order.length,
        ...(slotField(c) !== null ? { slot: slotField(c) as string } : {}),
        via: viaOf(c) as string,
        valid: held.get(r.id) !== null,
      }
    })
  )
  const shown = new Set(out.shown)
  for (const r of claimed) if (!shown.has(r.id)) hidden.add(r.id)
  for (const id of out.labelled) {
    const h = held.get(id)
    if (h) named.set(id, { auto: docName(h), autoId: h.doc.id })
  }
  return { hidden, named }
}

// What a runner reads of a run besides the doc: the room's state, the event and its message.
export interface PostRun {
  s: Summary
  author: string
  me: string
  doc: string
  event: AutoEvent
  tz?: string
  eventKey: string
  gathered?: CardRef[]
  // The event's message: its channel and, for a thread reply, its root.
  message?: { id: string; chan: string; thread?: string }
}

// Where an action posts or acts: its channel, and the message it is about.
const whereOf = (r: PostRun, a: PostAction): string | null =>
  CARDS.includes(a.kind)
    ? a.channel
    : a.kind === 'send_message'
      ? (a.channel ?? r.event.channel ?? null)
      : (r.message?.chan ?? null)

// Whether the author and this runner may both carry out `a` here: both view the channel the
// event happened in, so a post never tells of a channel they can't see.
export const mayCarryPost = (r: PostRun, a: PostAction) => {
  const ch = whereOf(r, a)
  if (!ch) return false
  const seen = r.event.channel
  const F = chanFactsOf(r.s)
  if (seen && ![r.author, r.me].every(ik => canView(F, ik, seen))) return false
  if (a.kind !== 'send_message' && !CARDS.includes(a.kind) && !r.message) return false
  if (a.kind === 'start_thread' && r.message?.thread) return false
  return mayPost(r.s, r.author, r.me, CARDS.includes(a.kind) ? 'send_message' : a.kind, ch)
}

// The event's own time, even if a runner catches up with a slot later.
export function calendar(tz: unknown, at: number) {
  if (!Number.isFinite(new Date(at * 1000).getTime())) return {}
  const offset = zoneOffsets(typeof tz === 'string' ? tz : 'UTC')?.at(at)
  if (offset == null) return {}
  const local = new Date((at + offset) * 1000)
  if (!Number.isFinite(local.getTime())) return {}
  const iso = local.toISOString()
  return { date: iso.slice(0, 10), time: iso.slice(11, 16) }
}

// A room link stays in the fragment. Only the event and its destination, never a command
// argument or the displayed name of a channel, can supply the link targets.
export function varsOf(
  cx: ServerCtx,
  room: string,
  s: Summary,
  event: AutoEvent,
  tz: unknown,
  destination?: string | null,
  role: string | null = null
) {
  const ik = event.member?.name
  const ch = event.channel ?? destination
  const values: Record<string, string> = {
    server: nameOf(s, cx.local.display)?.name ?? 'P2P server',
    count: String(membersOf(s).filter(m => m.m === 'join' && !waits(s, role, m.ik)).length),
    ...Object.fromEntries(Object.entries(event.argsShown ?? {}).map(([k, v]) => [`args.${k}`, v])),
  }
  if (event.counter_value !== undefined) {
    values.value = String(event.counter_value)
    if (event.counter === 'xp') values.level = String(levelOf(event.counter_value))
  }
  Object.assign(values, calendar(tz, event.at))
  if (ch) {
    values.channel = placeShareUrl('', { kind: 'peer', room, ch, event: null })
    if (event.channel && event.message)
      values['message.link'] = placeShareUrl('', { kind: 'peer', room, ch, event: event.message })
  }
  const count = event.emoji && event.content?.reactions?.[event.emoji]
  if (typeof count === 'number') values['reaction.count'] = String(count)
  return { name: ik ?? '', display: ik ? cx.nameOf(ik, room) : '', values, ping: false }
}

// Whether the post of `a` for this run is there already: a message of its slot in its channel
// that this device believes, the reactions, the pin.
export async function postDone(
  cx: ServerCtx,
  room: string,
  docs: Docs,
  r: PostRun,
  a: PostAction
): Promise<boolean> {
  const ch = whereOf(r, a)
  if (!ch) return true
  if (CARDS.includes(a.kind)) return cardDone(cx, room, docs, r, ch, a.aid)
  if (a.kind === 'react' || a.kind === 'pin') {
    if (!r.message) return true
    const on = await cx.db.getAllFromIndex('events', 'room_target', [room, r.message.id])
    const live = (type: string, key?: string) => {
      const latest = on
        .filter(e => e.type === type && (key === undefined || contentOf(e).key === key))
        .sort((x, y) => (x.sortKey < y.sortKey ? -1 : 1))
        .pop()
      return !!latest && contentOf(latest).on === true
    }
    return a.kind === 'pin' ? live('pin') : a.emojis.every(e => live('react', e))
  }
  const slot = slotOf(r.doc, r.eventKey, a.aid)
  const range = IDBKeyRange.bound([room, ch, ''], [room, ch, '￿'])
  let cursor = await cx.db
    .transaction('events')
    .store.index('room_chan_sort')
    .openCursor(range, 'prev')
  for (let n = 0; cursor && n < LOOK_BACK; n++) {
    const rec = cursor.value
    if (rec.type === 'msg' && slotField(contentOf(rec)) === slot && believedDoc(r.s, docs, rec))
      return true
    cursor = await cursor.continue()
  }
  return false
}

// Carries out posting action `a` for this run on this device.
export async function carryPost(
  cx: ServerCtx,
  room: string,
  docs: Docs,
  r: PostRun,
  a: PostAction
): Promise<Carried> {
  if (!mayCarryPost(r, a)) return 'refused'
  if (!CARDS.includes(a.kind) && (await postDone(cx, room, docs, r, a))) return 'skipped'
  const ch = whereOf(r, a) as string
  const auto = { via: r.doc, slot: slotOf(r.doc, r.eventKey, a.aid) }
  const render = (t: string) =>
    renderTemplate(t, varsOf(cx, room, r.s, r.event, r.tz, ch, memberRole(assembled(docs), r.s)))
  const message = r.message
  try {
    switch (a.kind) {
      case 'send_message':
        await send(cx, room, { ch, body: render(a.text), auto })
        break
      case 'reply':
        await send(cx, room, {
          ch,
          body: render(a.text),
          reply: message?.id,
          ...(message?.thread ? { thread: message.thread } : {}),
          auto,
        })
        break
      case 'start_thread':
        await send(cx, room, { ch, body: render(a.text), thread: message?.id, auto })
        break
      case 'react':
        for (const e of a.emojis) await react(cx, room, message?.id as string, e, true, r.doc)
        break
      case 'pin':
        await pin(cx, room, message?.id as string, true, r.doc)
        break
      case 'log':
      case 'alert': {
        const at = r.event.channel ? channelOf(r.s, r.event.channel) : undefined
        const text = card(r.event, typeof at?.name === 'string' ? at.name : null)
        const body = a.kind === 'alert' && a.text ? `${render(a.text)}\n\n${text}` : text
        return carryCard(cx, room, docs, r, ch, a.aid, body, a.kind === 'alert')
      }
    }
  } catch {
    return 'failed'
  }
  return 'done'
}
