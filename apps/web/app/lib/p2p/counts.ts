import { answer, core } from './core_load'
import type { ChanCounts, RoomRecord } from './db'

export interface CountArrival {
  unread: boolean
  ping: boolean
  counted: boolean
  thread: string | null
}

type Change =
  | { op: 'arrive'; items: CountArrival[] }
  | { op: 'read'; last: number; drop: Readonly<Record<string, number>> }
  | { op: 'unread'; seq: number; unread: number }
  | { op: 'subtract'; thread: string | null; n: number }
  | { op: 'readThread'; root: string }

// Send only the counter columns. DM room records also hold keys and the DAG frontier.
function change(old: ChanCounts | undefined, channel: boolean, op: Change) {
  return answer<ChanCounts | null>(
    core().changeCounts(JSON.stringify(old ?? null), channel, JSON.stringify(op))
  )
}

export function dmCounts(room: RoomRecord, op: Change): RoomRecord | null {
  const { unread, pings, readSeq, threads } = room
  const next = change({ unread, pings, readSeq, threads }, false, op)
  return next ? { ...room, ...next, threads: next.threads } : null
}

export function channelCounts(room: RoomRecord, ch: string, op: Change): RoomRecord | null {
  const next = change(room.chans?.[ch], true, op)
  return next ? { ...room, chans: { ...room.chans, [ch]: next } } : null
}

export function arrivals(room: RoomRecord, batch: Map<string, CountArrival[]>): RoomRecord {
  const chans = Object.assign(Object.create(null) as Record<string, ChanCounts>, room.chans)
  for (const [ch, items] of batch) {
    const next = change(chans[ch], true, { op: 'arrive', items })
    if (next) chans[ch] = next
  }
  return { ...room, chans }
}

export const threadPingTotal = (threads: Record<string, number> | undefined) =>
  threads ? core().threadPingTotal(JSON.stringify(threads)) : 0
