import { answer, core } from './core_load'
import type { P2pStore, RoomRecord } from './db'
import { editOf, expiryMsOf, isRedactedBy, reactionsOf } from './dm'
import type { EditContent, MsgContent } from './content'
import {
  counterKey,
  lessChannelPings,
  lessDmPings,
  isSealedPing,
  logValue,
  markSeen,
  parseLog,
  pingUnread,
  PING_LOG,
  readSeqs,
  whatOf,
  type PingDisplay,
  type PingRec,
  type PingRow,
  type InboxLimits,
  type PingText,
} from './inbox'
import { LOCAL } from './limits'
import { time } from '../platform/time'
import type { Cancel } from '../clock'
import type { Sealing } from './sealed_db'
import { PING_STORE, writeInbox } from './ping_records'
export { pingOf, sealPings, PING_STORE } from './ping_records'

// The stored rows as the inbox reads them; a sealed row that doesn't open is left out.
export const openPings = async (sealing: Sealing | undefined, rows: PingRow[]) => {
  const out: PingRec[] = []
  for (const p of rows) {
    if (!isSealedPing(p)) {
      out.push(p)
      continue
    }
    const { box, ...base } = p
    const what = sealing ? whatOf(await sealing.unbox(PING_STORE, p.id, p.room, box)) : null
    if (what) out.push({ ...base, ...what })
  }
  return out
}

// The stored ping rows and the read positions, as stored; sealed rows stay boxed.
const storedPings = async (s: P2pStore) => {
  // Read the matching counter positions and log from the same database snapshot.
  const tx = s.db.transaction(['rooms', 'meta'])
  const [raw, rooms] = await Promise.all([
    tx.objectStore('meta').get(PING_LOG),
    tx.objectStore('rooms').getAll(),
    tx.done,
  ])
  return { list: parseLog(raw), readSeq: readSeqs(rooms) }
}

// The noted pings and the read positions, as stored.
export const readPings = async (s: P2pStore) => {
  const { list, readSeq } = await storedPings(s)
  return { list: await openPings(s.sealing, list), readSeq }
}

// Verify the stored target independently of how a tab is allowed to display it.
const storedTarget = async (s: P2pStore, p: PingRec, now: () => number) => {
  const id = p.kind === 'reaction' ? p.target : p.id
  const rec = id ? await s.event(id) : undefined
  if (
    !rec ||
    rec.room !== p.room ||
    (rec.chan ?? null) !== p.ch ||
    rec.type !== 'msg' ||
    rec.redacted ||
    rec.unreadable ||
    rec.purged ||
    (rec.thread ?? null) !== (p.thread ?? null) ||
    (p.kind !== 'reaction' && rec.sender !== p.actor)
  )
    return null
  const end = expiryMsOf(rec)
  if (end !== null && end <= now()) return null
  if (p.kind === 'reaction') {
    const reaction = await s.event(p.id)
    if (
      !reaction ||
      reaction.room !== p.room ||
      reaction.type !== 'react' ||
      reaction.target !== id ||
      reaction.sender !== p.actor ||
      reaction.unreadable ||
      reaction.redacted ||
      reaction.purged
    )
      return null
  }
  const c = rec.wire.c as MsgContent | null
  if (!c || rec.disappearAt !== undefined) return null
  return { rec, c, end }
}

// A reader has the last committed channel counters and membership but no live room
// evaluator. It can retain a badge without authorizing any text or external action.
export const readerHasTarget = async (s: P2pStore, p: PingRec) =>
  p.ch !== null && (await storedTarget(s, p, wallTime)) !== null

// The message a ping shows (for a reaction, the message reacted to), while it is there.
const shownMessage = async (s: P2pStore, p: PingRec, now: () => number, display?: PingDisplay) => {
  const room = display?.get(p)
  if (p.ch !== null && !room) return null
  const stored = await storedTarget(s, p, now)
  if (!stored) return null
  const { rec, c, end } = stored
  if (room) {
    const edit = room.edit && !c.fwd && !c.poll ? await s.event(room.edit) : null
    if (
      room.edit &&
      !c.fwd &&
      !c.poll &&
      (!edit ||
        edit.room !== rec.room ||
        edit.target !== rec.id ||
        edit.type !== 'edit' ||
        edit.sender !== rec.sender ||
        edit.unreadable ||
        edit.purged ||
        edit.redacted ||
        !edit.wire.c)
    )
      return null
    return { c, edit, end, automated: room.automated }
  }
  const related = await s.db.getAllFromIndex('events', 'room_target', [p.room, rec.id])
  if (isRedactedBy(rec, related)) return null
  if (
    p.kind === 'reaction' &&
    !reactionsOf(related, rec.sender).some(r => r.key === p.emoji && r.by.includes(p.actor))
  )
    return null
  return { c, end, edit: c.fwd || c.poll ? null : editOf(rec, related), automated: false }
}

const wallTime = () => time().now()

export const pingAlive = async (s: P2pStore, p: PingRec, now = wallTime, display?: PingDisplay) => {
  try {
    return (await shownMessage(s, p, now, display)) !== null
  } catch {
    return false
  }
}

// What a ping shows: its message as last edited; null once that message is gone or hidden.
export const pingText = async (
  s: P2pStore,
  p: PingRec,
  now = wallTime,
  display?: PingDisplay
): Promise<PingText | null> => {
  try {
    const shown = await shownMessage(s, p, now, display)
    if (!shown) return null
    const { c, edit, automated, end } = shown
    if (end !== null && end <= now()) return null
    const att = c.fwd?.att ?? c.att ?? []
    return {
      ...(edit ? { edit: edit.id } : {}),
      content: edit ? (edit.wire.c as EditContent).body : (c.fwd?.body ?? c.body),
      media: att[0]?.name ?? null,
      mediaSpoiler: att[0]?.spoiler === true,
      ...(end !== null ? { expiresAtMs: end } : {}),
      ...(automated || c.hook !== undefined || c.via !== undefined ? { automated: true } : {}),
    }
  } catch {
    return null
  }
}

interface CounterObserver {
  pingCountsChanged(room: RoomRecord): void
}

export interface PingLogDeps {
  store: P2pStore
  dms: CounterObserver
  servers: CounterObserver
  onWrite?: () => void
  broadcast?: () => void
  limits?: Partial<InboxLimits>
}

// Arrival records are already durable by the time the app hears about them. Only hints to
// other tabs are batched. Stopping a node never discards an unwritten mention.
export class PingLog {
  private timer: Cancel | null = null
  private stopped = false
  readonly limits: InboxLimits

  constructor(private deps: PingLogDeps) {
    this.limits = { ...LOCAL.inbox, ...deps.limits }
  }

  committed() {
    if (this.stopped) return
    this.deps.onWrite?.()
    if (!this.deps.broadcast || this.timer) return
    this.timer = time().after(this.limits.pingBatchMs, () => {
      this.timer = null
      this.deps.broadcast?.()
    })
  }

  stop() {
    this.stopped = true
    this.timer?.()
    this.timer = null
  }

  read() {
    return readPings(this.deps.store)
  }

  // Notifications already removed from their counters by a conversation read.
  async seen(ids: readonly string[]) {
    if (!ids.length || this.stopped) return
    const want = new Set(ids)
    try {
      const changed = await writeInbox(this.deps.store, async tx => {
        const meta = tx.objectStore('meta')
        const list = parseLog(await meta.get(PING_LOG))
        if (!list.some(p => !p.seen && want.has(p.id))) return false
        await meta.put(logValue(markSeen(list, want)), PING_LOG)
        return true
      })
      if (changed) this.committed()
    } catch {
      // The next conversation read can reconcile the remaining thread rows.
    }
  }

  // Thread lookups need only plain metadata, even on sealed rows.
  async threadPings(room: string, ch: string | null) {
    const { list, readSeq } = await storedPings(this.deps.store)
    return list.flatMap(p =>
      p.room === room && p.ch === ch && p.thread && pingUnread(p, readSeq)
        ? [{ id: p.id, thread: p.thread }]
        : []
    )
  }

  async ofThread(room: string, ch: string | null, root: string) {
    const rows = await this.threadPings(room, ch)
    return rows.filter(p => p.thread === root).map(p => p.id)
  }

  // Opening a box can itself need a database read for an old key. Resolve the immutable event
  // IDs before taking the write lock. Re-read seen flags and read positions under that lock.
  async markOrThrow(ids: readonly string[]) {
    if (!ids.length || this.stopped) return 0
    const { store } = this.deps
    const want = new Set(ids)
    const rows = parseLog(await store.meta<unknown>(PING_LOG)).filter(
      p => want.has(p.id) && !p.seen
    )
    const opened = new Map((await openPings(store.sealing, rows)).map(p => [p.id, p]))
    if (!opened.size || this.stopped) return 0
    const updated = new Map<string, RoomRecord>()
    const marked = await writeInbox(store, async tx => {
      const meta = tx.objectStore('meta')
      const rooms = tx.objectStore('rooms')
      const list = parseLog(await meta.get(PING_LOG))
      const records = new Map<string, RoomRecord>()
      for (const id of new Set([...opened.values()].map(p => p.room))) {
        const current = await rooms.get(id)
        if (current) records.set(id, current)
      }
      // Send just the immutable metadata and the counters under this transaction's lock.
      // Sealed boxes never cross the boundary.
      const metadata = ({ id, room, ch, thread, actor, seq, seen }: PingRow) => ({
        id,
        room,
        ch,
        thread,
        actor,
        seq,
        seen,
      })
      const counters = new Map<string, { peer?: string; seq: number }>()
      for (const p of opened.values()) {
        const room = records.get(p.room)
        if (!room) continue
        if (room.kind === 'dm' && p.ch === null)
          counters.set(counterKey(p), { peer: room.peer, seq: room.readSeq })
        if (room.kind === 'server' && p.ch !== null)
          counters.set(counterKey(p), { seq: room.chans?.[p.ch]?.readSeq ?? 0 })
      }
      const ids = answer<string[]>(
        core().markablePings(
          JSON.stringify(list.filter(p => opened.has(p.id)).map(metadata)),
          JSON.stringify([...opened.values()].map(metadata)),
          JSON.stringify(Object.fromEntries(counters))
        )
      )
      const seen = new Set(ids)
      for (const id of seen) {
        const p = opened.get(id)!
        const room = updated.get(p.room) ?? records.get(p.room)!
        if (p.uncounted) continue
        const next =
          p.ch === null
            ? lessDmPings(room, 1, p.thread ?? null)
            : lessChannelPings(room, p.ch, 1, p.thread ?? null)
        if (next) updated.set(room.id, next)
      }
      if (!seen.size) return 0
      for (const room of updated.values()) await rooms.put(room)
      await meta.put(logValue(markSeen(list, seen)), PING_LOG)
      return seen.size
    })
    if (marked && !this.stopped) {
      for (const room of updated.values())
        (room.kind === 'server' ? this.deps.servers : this.deps.dms).pingCountsChanged(room)
      this.committed()
    }
    return marked
  }

  // Background read reconciliation can try again after a storage failure.
  mark(ids: readonly string[]) {
    return this.markOrThrow(ids).catch(() => 0)
  }
}
