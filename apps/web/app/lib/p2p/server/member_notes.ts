import { isRecord } from '../../bytes'
import { canSend, canView, everyoneSees, KICK } from '../acl/rules'
import type { Summary } from '../acl/summary'
import { serverWire, type EventRecord } from '../db'
import type { Message } from '../frames'
import { isEventId } from '../content'
import { liveCerts, peerId } from '../keys'
import type { Session } from '../session'
import { can, chanFactsOf, channelsOf, membershipOf, outranks, timedOut } from '../state'
import type { ServerCtx } from './context'
import { keepNotice, dismissNotice, noticesOf } from './notices'
import { ServerError } from './types'

// Notes are signed in a channel selected by the moderator. Deletions are signed tombstones,
// so another moderator with Kick can remove a note without broader message deletion rights.
const NOTE = 'member_note'
const WARNING = 'member_warn'
const KEEP = 7 * 86400_000
const QUEUE = 'member_warnings'
const allowed = (s: Summary, by: string, to: string) =>
  can(s, by, KICK) && membershipOf(s, to) === 'join'
const valid = (value: unknown, max: number): value is string =>
  typeof value === 'string' && !!value.trim() && value.length <= max * 2 && [...value].length <= max
function channels(cx: ServerCtx, room: string, to: string, warning = false) {
  const s = cx.sumOf(room)
  if (
    !allowed(s, cx.me, to) ||
    timedOut(s, cx.me, cx.clock.now()) ||
    (warning && !outranks(s, cx.me, to))
  )
    throw new ServerError('You cannot moderate this member')
  const f = chanFactsOf(s)
  return channelsOf(s, cx.local.display).filter(
    c =>
      c.kind === 'text' &&
      !c.disappear_seconds &&
      canView(f, cx.me, c.id) &&
      canSend(f, cx.me, c.id) &&
      (warning ? canView(f, to, c.id) : !everyoneSees(f, c.id))
  )
}
export async function noteChannels(cx: ServerCtx, room: string, to: string) {
  return channels(cx, room, to).map(({ id, name }) => ({ id, name }))
}

export async function listNotes(cx: ServerCtx, room: string, to: string, ch: string) {
  if (!channels(cx, room, to).some(c => c.id === ch))
    throw new ServerError('Choose a restricted staff channel you can post in')
  const records = (
    await cx.db.getAllFromIndex(
      'events',
      'room_type_sort',
      IDBKeyRange.bound([room, NOTE, ''], [room, NOTE, '\uffff'])
    )
  ).filter(
    r =>
      r.chan === ch &&
      r.layer === 'c' &&
      !r.redacted &&
      !r.unreadable &&
      !r.imp &&
      !r.purged &&
      !r.expired
  )
  const shown = await cx.host.display(
    room,
    records.map(r => r.id)
  )
  const s = cx.sumOf(room)
  const rows = new Map<string, { id: string; note: string; author: string; created_at: number }>()
  const gone = new Set<string>()
  for (const [i, r] of records.entries()) {
    if (!shown[i] || shown[i].hidden || shown[i].guest || !allowed(s, r.sender, to)) continue
    const c = serverWire(r).c
    if (!isRecord(c) || c.v !== 1 || c.ch !== ch || c.to !== to) continue
    if (typeof c.remove === 'string' && isEventId(c.remove)) gone.add(c.remove)
    else if (valid(c.note, 1000))
      rows.set(r.id, {
        id: r.id,
        note: c.note,
        author: cx.nameOf(r.sender, room),
        created_at: Math.floor(r.effTs / 1000),
      })
  }
  return [...rows.values()]
    .filter(row => !gone.has(row.id))
    .reverse()
    .slice(0, 100)
}

export async function writeNote(
  cx: ServerCtx,
  room: string,
  to: string,
  ch: string,
  change: { note: string } | { remove: string }
) {
  return cx.locked(room, async () => {
    const before = await listNotes(cx, room, to, ch)
    if ('remove' in change) {
      if (!before.some(r => r.id === change.remove))
        throw new ServerError('This note is no longer available')
    } else {
      if (!valid(change.note, 1000)) throw new ServerError('Enter a note up to 1,000 characters')
      if (before.length >= 100) throw new ServerError('This member already has 100 notes')
    }
    return cx.emitNow(room, NOTE, () => ({ ch, to, v: 1, ...change }), { L: 'c' })
  })
}

// Only a signed marker goes into shared history. The reason goes from the moderator to the
// target over their authenticated session and can wait for them to reconnect for seven days.
export function warningTarget(s: Summary, r: EventRecord) {
  if (
    r.type !== WARNING ||
    r.layer !== 'c' ||
    !r.chan ||
    r.imp ||
    r.redacted ||
    r.unreadable ||
    r.purged ||
    r.expired
  )
    return null
  const c = serverWire(r).c
  if (
    !isRecord(c) ||
    c.v !== 1 ||
    c.ch !== r.chan ||
    typeof c.to !== 'string' ||
    !allowed(s, r.sender, c.to) ||
    !outranks(s, r.sender, c.to)
  )
    return null
  return c.to
}
type Pending = { id: string; room: string; to: string; reason: string; at: number }
async function queue(cx: ServerCtx, add?: Pending, drop?: string) {
  const tx = cx.db.transaction('meta', 'readwrite')
  const raw = await tx.store.get(QUEUE)
  const rows: Pending[] = (Array.isArray(raw) ? raw : []).filter(
    (r: Pending) => r.id !== drop && cx.clock.now() - r.at < KEEP
  )
  if (add) rows.push(add)
  if (add || drop || (Array.isArray(raw) && rows.length !== raw.length))
    await tx.store.put(rows.slice(-100), QUEUE)
  await tx.done
  return rows
}
const incoming = new WeakMap<ServerCtx, Map<string, { session: Session; frame: Message }>>()
export async function receivedReason(cx: ServerCtx, m: Message, s: Session) {
  const { room, id, reason } = m
  const by = s.remote?.ik
  if (
    !by ||
    typeof room !== 'string' ||
    !cx.rooms.has(room) ||
    typeof id !== 'string' ||
    !isEventId(id) ||
    !valid(reason, 300)
  )
    return
  const st = cx.sumOf(room)
  if (!allowed(st, by, cx.me) || !outranks(st, by, cx.me)) return
  const r = await cx.db.get('events', id)
  if (!r) {
    let wait = incoming.get(cx)
    if (!wait) incoming.set(cx, (wait = new Map()))
    if (wait.size < 100) wait.set(id, { session: s, frame: m })
    return
  }
  if (
    r.room !== room ||
    r.sender !== by ||
    warningTarget(st, r) !== cx.me ||
    cx.clock.now() - r.effTs >= KEEP
  )
    return
  const [display] = await cx.host.display(room, [id])
  if (!display || display.hidden || display.guest) return
  dismissNotice(cx, room, 'warning-' + id)
  keepNotice(cx, room, {
    id: 'reason-' + id,
    kind: 'warning',
    channel: r.chan!,
    text: 'You got a warning: ' + reason,
    from: cx.nameOf(by, room),
    at: r.effTs,
  })
  await s.send({ t: 'gwarned', room, id })
}
export async function receivedWarnings(cx: ServerCtx, room: string, recs: readonly EventRecord[]) {
  for (const r of recs) {
    if (warningTarget(cx.sumOf(room), r) !== cx.me || cx.clock.now() - r.effTs >= KEEP) continue
    const [display] = await cx.host.display(room, [r.id])
    if (!display || display.hidden || display.guest) continue
    const waiting = incoming.get(cx)?.get(r.id)
    if (waiting) {
      incoming.get(cx)?.delete(r.id)
      await receivedReason(cx, waiting.frame, waiting.session)
    } else if (!noticesOf(cx, room).some(n => n.id === 'reason-' + r.id))
      keepNotice(cx, room, {
        id: 'warning-' + r.id,
        kind: 'warning',
        channel: r.chan!,
        text: 'You got a warning. The reason arrives directly from the moderator.',
        from: cx.nameOf(r.sender, room),
        at: r.effTs,
      })
  }
}
export async function retryWarnings(cx: ServerCtx, s: Session) {
  const ik = s.remote?.ik
  if (!ik) return
  for (const pending of await queue(cx)) {
    if (pending.to !== ik || !cx.rooms.has(pending.room)) continue
    const st = cx.sumOf(pending.room)
    if (allowed(st, cx.me, ik) && outranks(st, cx.me, ik))
      await s.send({ t: 'gwarn', room: pending.room, id: pending.id, reason: pending.reason })
  }
}
export async function acknowledged(cx: ServerCtx, m: Message, s: Session) {
  if (typeof m.id !== 'string' || !isEventId(m.id)) return
  const r = await cx.db.get('events', m.id)
  if (
    r &&
    r.room === m.room &&
    r.sender === cx.me &&
    s.remote?.ik &&
    warningTarget(cx.sumOf(r.room), r) === s.remote.ik
  )
    await queue(cx, undefined, r.id)
}
export async function warn(cx: ServerCtx, room: string, to: string, reason: string) {
  if (!valid(reason, 300)) throw new ServerError('Enter a reason up to 300 characters')
  const id = await cx.locked(room, async () => {
    const ch = channels(cx, room, to, true)[0]?.id
    if (!ch) throw new ServerError('This member needs a shared text channel')
    return cx.emitNow(room, WARNING, () => ({ ch, to, v: 1 }), { L: 'c' })
  })
  await queue(cx, { id, room, to, reason: reason.trim(), at: cx.clock.now() })
  const devices = cx.deps.node.anyDevicesOf(to)
  if (devices)
    for (const cert of liveCerts(devices.certs, devices.revocations)) {
      const s = await cx.deps.node.dialPeer(peerId(cert.dk), { rci: room }).catch(() => null)
      if (s?.remote?.ik === to) await retryWarnings(cx, s).catch(() => {})
    }
  return id
}
