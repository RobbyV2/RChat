import { gatherCard } from '../../automation'
import { isRecord } from '../../bytes'
import { b64u, canonicalBytes } from '../canonical'
import { LIMITS } from '../content'
import { serverWire, type EventRecord } from '../db'
import { sortKeyOf } from '../event_v1'
import { digest } from '../hashing'
import type { Docs } from '../automation_docs'
import type { ServerCtx } from './context'
import { edit, send } from './messages'
import { believedDoc, slotField, type PostRun } from './post_runs'
import type { Carried } from './runner'
import type { AutoEvent } from '../../automation'

// The minute, an opaque target and an opaque effect name are sufficient to find
// an earlier entry. The event key may contain private command arguments.
const opaque = async (parts: unknown[]) => b64u((await digest(canonicalBytes(parts))).slice(0, 16))

export interface CardRef {
  key: string
  id: string
  count: number
  cap: number
}

const moderationComponents = (ev: AutoEvent): unknown[][] => {
  const row: unknown[] = []
  const member = ev.member?.name
  const button = (cid: string, label: string, action: string, target: string, style: string) => ({
    type: 'button',
    cid,
    label,
    style,
    do: 'moderation',
    action,
    target,
  })
  if (ev.kind === 'member_left' && ev.banned && member)
    row.push(button('mod-unban', 'Unban', 'unban', member, 'primary'))
  if (
    (ev.kind === 'member_joined' || ev.kind === 'member_admitted') &&
    member &&
    ev.member?.gate === 1
  )
    row.push(button('mod-let-in', 'Let in', 'let_in', member, 'primary'))
  if ((ev.kind === 'message_sent' || ev.kind === 'message_edited') && ev.message)
    row.push(button('mod-delete', 'Delete message', 'delete_message', ev.message, 'danger'))
  if (
    (ev.kind === 'member_joined' || ev.kind === 'member_admitted' || ev.kind === 'member_left') &&
    member
  )
    row.push(button('mod-timeout', 'Time out', 'timeout', member, 'danger'))
  return row.length ? [row] : []
}

export const cardSlot = (record: EventRecord) => {
  const raw = serverWire(record).c
  const slot = isRecord(raw) ? slotField(raw) : null
  const fields = slot?.match(/^([^:]+:card:(-?\d+):([\w-]{22}|-)):([\w-]{22})$/)
  if (!fields || !isRecord(raw) || typeof raw.body !== 'string') return null
  return {
    key: fields[1],
    minute: Number(fields[2]),
    target: fields[3],
    id: fields[4],
    body: raw.body,
  }
}

// Serialise one device's runs in this room without holding the signing lock.
const pending = new WeakMap<ServerCtx, Map<string, Promise<Carried>>>()

export function carryCard(
  cx: ServerCtx,
  room: string,
  docs: Docs,
  r: PostRun,
  ch: string,
  aid: string,
  item: string,
  alert = false
) {
  let rooms = pending.get(cx)
  if (!rooms) {
    rooms = new Map()
    pending.set(cx, rooms)
  }
  const previous = rooms.get(room) ?? Promise.resolve()
  const current = previous
    .then(() => append(cx, room, docs, r, ch, aid, item, alert))
    .catch((): Carried => 'failed')
  rooms.set(room, current)
  return current
}

const effect = (room: string, r: PostRun, aid: string) => opaque([room, r.doc, r.eventKey, aid])

// Consult only signed roots that this device accepts and edits by their author.
// Loading the actual effects also works after a restart or a change of runner.
async function existing(cx: ServerCtx, room: string, docs: Docs, r: PostRun, ch: string) {
  const minute = Math.floor(r.event.at / 60)
  const prefix = r.doc + ':card:' + minute + ':'
  const range = IDBKeyRange.bound(
    [room, ch, sortKeyOf(Math.max(0, minute * 60000 - 60000), 0, '')],
    [room, ch, '\uffff']
  )
  const roots = (await cx.db.getAllFromIndex('events', 'room_chan_sort', range)).filter(
    rec =>
      rec.type === 'msg' &&
      !rec.redacted &&
      !rec.purged &&
      cardSlot(rec)?.key.startsWith(prefix) &&
      believedDoc(r.s, docs, rec)?.doc.id === r.doc
  )
  const cards = new Map<string, { root: EventRecord; body: string; entries: Set<string> }>()
  for (const root of roots) {
    const slot = cardSlot(root)
    if (!slot) continue
    const prior = cards.get(slot.target)
    const entries = prior?.entries ?? new Set<string>()
    entries.add(slot.id)
    let body = slot.body
    const edits = await cx.db.getAllFromIndex('events', 'room_target', [room, root.id])
    edits.sort((a, b) => (a.sortKey < b.sortKey ? -1 : 1))
    for (const e of edits) {
      if (e.type !== 'edit' || e.sender !== root.sender || e.chan !== ch) continue
      const next = cardSlot(e)
      if (next?.key !== slot.key) continue
      entries.add(next.id)
      body = next.body
    }
    cards.set(slot.target, { root, body, entries })
  }
  return { cards, prefix, minute }
}

export async function cardDone(
  cx: ServerCtx,
  room: string,
  docs: Docs,
  r: PostRun,
  ch: string,
  aid: string
) {
  const id = await effect(room, r, aid)
  const { cards } = await existing(cx, room, docs, r, ch)
  for (const card of cards.values()) if (card.entries.has(id)) return true
  return false
}

async function append(
  cx: ServerCtx,
  room: string,
  docs: Docs,
  r: PostRun,
  ch: string,
  aid: string,
  item: string,
  alert: boolean
): Promise<Carried> {
  const { cards, minute, prefix } = await existing(cx, room, docs, r, ch)
  const id = await effect(room, r, aid)
  for (const card of cards.values()) if (card.entries.has(id)) return 'skipped'
  const target = await opaque([
    room,
    r.doc,
    minute,
    ch,
    aid,
    r.event.member?.name ?? r.event.channel ?? 'server',
  ])
  const made = cards.size - Number(cards.has('-'))
  const known = cards.has(target)
  const summary = gatherCard(made, known, '', 1, '', LIMITS.body).summary
  const bucket = summary ? '-' : target
  const prev = cards.get(bucket)
  const count = (prev?.entries.size ?? 0) + 1
  const next = gatherCard(made, known, prev?.body ?? '', count, item, LIMITS.body)
  const key = prefix + bucket
  const auto = { via: r.doc, slot: key + ':' + id }
  const components = alert ? moderationComponents(r.event) : undefined
  // One writer edits its own card. On handover, the next writer signs a
  // continuation. Readers show the most recent root for that minute and target.
  if (prev?.root.sender === cx.me) {
    await edit(cx, room, prev.root.id, next.text, undefined, undefined, auto, components)
  } else {
    await send(cx, room, { ch, body: next.text, auto, ...(components ? { components } : {}) })
  }
  r.gathered?.push({ key, count, cap: next.ids, id: r.event.message ?? id })
  return 'done'
}
