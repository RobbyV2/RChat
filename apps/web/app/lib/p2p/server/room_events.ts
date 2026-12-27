import { schedulesStage, canView } from '../acl/rules'
import { serverWire } from '../db'
import { expired } from '../disappear'
import { chanFactsOf, timedOut } from '../state'
import {
  eventWinners,
  nextEvent,
  readEvent,
  type EventWrite,
  type PeerEventChange,
} from '../room_events'
import type { ServerCtx } from './context'
import { newShortId, ServerError } from './types'

function rooms(cx: ServerCtx, room: string) {
  const sum = cx.sumOf(room)
  const f = chanFactsOf(sum)
  const visible = Object.keys(sum.channels).filter(
    ch =>
      sum.members[cx.me]?.m === 'join' &&
      sum.channels[ch].kind === 'voice' &&
      !sum.channels[ch].gone &&
      canView(f, cx.me, ch)
  )
  const manageable =
    cx.readOnly(room) || timedOut(sum, cx.me, cx.clock.now())
      ? []
      : visible.filter(ch => schedulesStage(f, cx.me, ch))
  return { visible, manageable }
}

// Read just this content kind. Only the resolver can vouch for an author's
// authority at the signed ACL position, and for a device's non-revocation.
export async function list(cx: ServerCtx, room: string) {
  await cx.ensureRt(room).loading
  const { visible, manageable } = rooms(cx, room)
  const allowed = new Set(visible)
  const events: EventWrite[] = []
  if (allowed.size) {
    const range = IDBKeyRange.bound([room, 'revent', ''], [room, 'revent', '\uffff'])
    let cursor = await cx.db.transaction('events').store.index('room_type_sort').openCursor(range)
    const writes: EventWrite[] = []
    while (cursor) {
      const row = cursor.value
      const wire = serverWire(row)
      const e =
        row.layer === 'c' &&
        !row.redacted &&
        !row.purged &&
        !row.imp &&
        !row.unreadable &&
        !expired(row, cx.clock.now())
          ? readEvent(wire.c)
          : null
      if (e && row.chan === e.ch && allowed.has(e.ch))
        writes.push({ ...e, by: row.sender, ts: wire.ev.ts, op: row.id })
      cursor = await cursor.continue()
    }
    for (let at = 0; at < writes.length; at += 128) {
      const chunk = writes.slice(at, at + 128)
      const ids = chunk.map(op => op.op)
      const shown = await cx.host.display(room, ids, cx.me)
      const history = await cx.host.history(room, cx.me, ids)
      chunk.forEach((op, i) => {
        if (history[i] && shown[i]?.roomEvent && !shown[i]?.hidden) events.push(op)
      })
    }
  }
  return { manageable, events: eventWinners(events, Math.floor(cx.clock.now() / 1000)) }
}

// The signed live event identifies the moderator who opened the floor. When
// two moderators start different events offline, peers use the same tie break.
export async function speaker(cx: ServerCtx, room: string, ch: string) {
  let best: EventWrite | undefined
  for (const e of (await list(cx, room)).events) {
    if (e.ch !== ch || e.status !== 'live') continue
    if (!best || e.ts > best.ts || (e.ts === best.ts && e.op > best.op)) best = e
  }
  return best ? { sid: best.op, by: best.by, topic: best.title, at: best.ts } : null
}

export function write(
  cx: ServerCtx,
  room: string,
  change: PeerEventChange,
  current: () => boolean
) {
  return cx.locked(room, async () => {
    const page = await list(cx, room)
    const id = await cx.emitNow(
      room,
      'revent',
      (_plan, signedMs) => {
        if (!current() || !rooms(cx, room).manageable.includes(change.ch))
          throw new ServerError('Only a room moderator can change this event')
        if (change.action === 'start' || change.action === 'end') {
          const seat = cx.voice.current()
          if (seat?.room !== room || seat.ch !== change.ch)
            throw new ServerError('Join this room first')
        }
        const e = nextEvent(change, page.events, Math.floor(signedMs / 1000), newShortId)
        return { ...e }
      },
      { L: 'c' }
    )
    await cx.voice.refreshEvent(room)
    return id
  })
}
