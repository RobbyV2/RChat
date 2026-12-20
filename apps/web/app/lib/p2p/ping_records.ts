import { answer, core } from './core_load'
import type { IDBPTransaction } from 'idb'
import type { EventRecord, P2pSchema, P2pStore, RoomRecord } from './db'
import type { PeerGroups } from './group_mentions'
import { during, type Sealing } from './sealed_db'
import {
  addPings,
  logValue,
  parseLog,
  PING_LOG,
  type InboxLimits,
  type P2pPingKind,
  type PingRec,
  type PingRow,
} from './inbox'

// The ping a counted arrival leaves in the log.
export const pingOf = (
  room: string,
  ch: string | null,
  kind: P2pPingKind,
  rec: EventRecord,
  thread: string | null = null,
  groups?: PeerGroups,
  uncounted = false
): PingRec => {
  const c = rec.wire.c as { key?: unknown } | null
  return answer(
    core().pingRecord(
      JSON.stringify({
        id: rec.id,
        room,
        ch,
        kind,
        groups,
        uncounted,
        actor: rec.sender,
        at: rec.receivedAt,
        seq: rec.seq,
        emoji: typeof c?.key === 'string' ? c.key : null,
        target: rec.target,
        thread,
      })
    )
  )
}

// The store of the device records of ping rows (sealed_db.ts).
export const PING_STORE = 'inbox'

// The rows of `add` as they are stored: a ping of a room or DM that stores its events sealed
// keeps its kind and emoji in a box.
export const sealPings = async (
  sealing: Sealing | undefined,
  add: PingRec[]
): Promise<PingRow[]> => {
  if (!sealing) return add
  const out: PingRow[] = []
  for (const p of add) {
    const { kind, emoji, groups, uncounted, ...base } = p
    const box = await sealing.box(PING_STORE, p.id, p.room, {
      kind,
      emoji,
      ...(groups ? { groups, uncounted: uncounted === true } : {}),
    })
    if (!box && sealing.on(p.room)) throw new Error('Could not seal inbox record')
    out.push(box ? { ...base, box } : p)
  }
  return out
}

// A counted arrival and its inbox row commit together, before acknowledging the event.
export async function appendPings(
  meta: {
    count(key: string): Promise<number>
    get(key: string): Promise<unknown>
    put(value: unknown, key: string): Promise<unknown>
  },
  sealing: Sealing | undefined,
  add: PingRec[],
  now: number,
  limits: InboxLimits
) {
  if (!add.length) return
  const rows =
    sealing && add.some(p => sealing.on(p.room)) ? await during(meta, sealPings(sealing, add)) : add
  const old = parseLog(await meta.get(PING_LOG))
  await meta.put(logValue(addPings<PingRow>(old, rows, now, limits)), PING_LOG)
}

// The same serialized transaction protects arrival and read operations. A failed seal or
// counter write must also roll back any changes already made to the other store.
export async function writeInbox<T>(
  store: P2pStore,
  update: (tx: IDBPTransaction<P2pSchema, ('rooms' | 'meta')[], 'readwrite'>) => Promise<T>
) {
  const tx = store.db.transaction(['rooms', 'meta'], 'readwrite')
  tx.done.catch(() => {})
  try {
    const value = await update(tx)
    await tx.done
    return value
  } catch (error) {
    try {
      tx.abort()
    } catch {
      // A failed write may already have aborted the transaction.
    }
    await tx.done.catch(() => {})
    throw error
  }
}

export async function countWithPings(
  store: P2pStore,
  room: string,
  count: (current: RoomRecord) => RoomRecord | null,
  pings: PingRec[],
  now: number,
  limits: InboxLimits
) {
  if (!pings.length) return store.updateRoom(room, cur => (cur ? count(cur) : null))
  return writeInbox(store, async tx => {
    const rooms = tx.objectStore('rooms')
    const current = await rooms.get(room)
    const next = current && count(current)
    if (next) {
      await rooms.put(next)
      await appendPings(tx.objectStore('meta'), store.sealing, pings, now, limits)
    }
    return next ?? current
  })
}
