import type { IDBPTransaction } from 'idb'
import {
  KEPT_BYTES,
  KEPT_TOTAL,
  keptDayKey,
  keptRoomBytesKey,
  keptRoomKey,
  keptSenderKey,
  type EventRecord,
  type KeptRecord,
  type P2pDatabase,
  type P2pSchema,
  type RoomRecord,
} from './db'
import type { Local } from './limits'

const DAY_MS = 86_400_000
const KEPT_DAY_LIMIT = 2_000
const KEPT_SHARE_FLOOR = 10_000
const KEPT_SHARE = 0.25

export type KeptLimits = Pick<Local, 'dag'>

export interface KeptPolicy {
  sets: readonly KeptRecord[]
}

export interface KeptDecision {
  matched: boolean
  keep: boolean
  // A matching server set whose sender passed the share is automatic content. It must use the
  // ordinary room and sender budgets, but the old rolling-share check is not applied twice.
  automatic: boolean
  full?: 'events' | 'bytes'
}

export interface KeptRoomStatus {
  room: string
  count: number
  bytes: number
}

export interface KeptStatus {
  sets: KeptRecord[]
  count: number
  bytes: number
  keptCap: number
  keptBytes: number
  remaining: number
  remainingBytes: number
  rooms: KeptRoomStatus[]
}

const active = (sets: readonly KeptRecord[]) => sets.filter(set => set.state === 'active')

export const policy = (sets: readonly KeptRecord[]): KeptPolicy => ({ sets: active(sets) })

export const matchesSet = (
  set: KeptRecord,
  room: Pick<RoomRecord, 'id' | 'kind'>,
  channel?: string
) => {
  if (set.state !== 'active') return false
  if (set.kind === 'dms') return room.kind === 'dm'
  if (set.kind === 'dm') return room.kind === 'dm' && set.room === room.id
  return (
    room.kind === 'server' &&
    set.room === room.id &&
    (set.channel === undefined || set.channel === channel)
  )
}

export const matchingSets = (
  sets: readonly KeptRecord[],
  room: Pick<RoomRecord, 'id' | 'kind'>,
  channel?: string
) => sets.filter(set => matchesSet(set, room, channel))

export const eventCanBeKept = (
  room: Pick<RoomRecord, 'kind'>,
  event: Pick<EventRecord, 'layer' | 'purged' | 'expired' | 'redacted' | 'unreadable'>
) =>
  !event.purged &&
  !event.expired &&
  !event.redacted &&
  !event.unreadable &&
  (room.kind === 'dm' || event.layer === 'c')

export const eventBytes = (wire: unknown) =>
  new TextEncoder().encode(JSON.stringify(wire)).byteLength

const eventDay = (event: { effTs: number; wire: unknown }) => {
  const wireTs = (event.wire as { ev?: { ts?: unknown } } | null)?.ev?.ts
  const ts = typeof event.effTs === 'number' ? event.effTs : (wireTs as number)
  return Math.floor(ts / DAY_MS)
}

const numberAt = async (meta: { get(key: string): Promise<unknown> }, key: string) => {
  const value = await meta.get(key)
  return typeof value === 'number' && Number.isFinite(value) ? value : 0
}

export const decideKept = async (
  meta: { get(key: string): Promise<unknown> },
  sets: readonly KeptRecord[],
  room: Pick<RoomRecord, 'id' | 'kind' | 'keptCount' | 'keptBytes'>,
  event: {
    sender: string
    effTs: number
    wire: unknown
    layer?: 'a' | 'c'
    purged?: true
    expired?: true
    redacted: boolean
    unreadable?: true
  },
  size: number,
  limits: KeptLimits,
  channel?: string
): Promise<KeptDecision> => {
  const matched = matchingSets(sets, room, channel)
  if (!matched.length || !eventCanBeKept(room, event))
    return { matched: matched.length > 0, keep: false, automatic: false }

  const keepAll = matched.some(set => set.keepAll.includes(event.sender))
  if (room.kind === 'server' && !keepAll) {
    const count = room.keptCount ?? (await numberAt(meta, keptRoomKey(room.id)))
    const sender = await numberAt(meta, keptSenderKey(room.id, event.sender))
    const share = Math.max(KEPT_SHARE_FLOOR, Math.ceil((count + 1) * KEPT_SHARE))
    const day = await numberAt(meta, keptDayKey(room.id, event.sender, eventDay(event)))
    if (sender >= share || day >= KEPT_DAY_LIMIT)
      return { matched: true, keep: false, automatic: true }
  }

  const total = await numberAt(meta, KEPT_TOTAL)
  if (total + 1 > limits.dag.keptCap)
    return { matched: true, keep: false, automatic: false, full: 'events' }
  const bytes = await numberAt(meta, KEPT_BYTES)
  if (bytes + size > limits.dag.keptBytes)
    return { matched: true, keep: false, automatic: false, full: 'bytes' }
  return { matched: true, keep: true, automatic: false }
}

export async function moveKept(
  meta: { get(key: string): Promise<unknown>; put(value: unknown, key: string): Promise<unknown> },
  room: Pick<RoomRecord, 'id' | 'keptCount' | 'keptBytes'>,
  sender: string | undefined,
  eventTs: number | undefined,
  count: number,
  bytes: number
) {
  const move = async (key: string, delta: number) => {
    if (!delta) return
    await meta.put(Math.max(0, (await numberAt(meta, key)) + delta), key)
  }
  await move(KEPT_TOTAL, count)
  await move(KEPT_BYTES, bytes)
  await move(keptRoomKey(room.id), count)
  await move(keptRoomBytesKey(room.id), bytes)
  if (sender && count) {
    await move(keptSenderKey(room.id, sender), count)
    if (eventTs !== undefined)
      await move(keptDayKey(room.id, sender, Math.floor(eventTs / DAY_MS)), count)
  }
  return {
    keptCount: Math.max(0, (room.keptCount ?? 0) + count),
    keptBytes: Math.max(0, (room.keptBytes ?? 0) + bytes),
  }
}

type KeptTx = IDBPTransaction<P2pSchema, ('kept' | 'events' | 'rooms' | 'meta')[], 'readwrite'>

const matchingEventSets = (sets: readonly KeptRecord[], room: RoomRecord, event: EventRecord) =>
  matchingSets(sets, room, event.chan)

// Reclassifies all existing rows after a set is changed. This is deliberately a single transaction
// so a restart cannot leave the kept marker and the counters disagree.
async function rebuild(tx: KeptTx, limits: KeptLimits) {
  const sets = active(await tx.objectStore('kept').getAll())
  const rooms = await tx.objectStore('rooms').getAll()
  const roomById = new Map(rooms.map(room => [room.id, room]))
  const events = await tx.objectStore('events').getAll()
  const meta = tx.objectStore('meta')
  const oldKeys = (await meta.getAllKeys()) as IDBValidKey[]
  for (const key of oldKeys) {
    if (typeof key !== 'string') continue
    if (
      key.startsWith('kroom\n') ||
      key.startsWith('kbytes\n') ||
      key.startsWith('ksender\n') ||
      key.startsWith('kday\n')
    )
      await meta.delete(key)
  }

  const countByRoom = new Map<string, number>()
  const bytesByRoom = new Map<string, number>()
  const senderByRoom = new Map<string, number>()
  const dayBySender = new Map<string, number>()
  const keptBySet = new Map<string, number>()
  let count = 0
  let bytes = 0
  const ordered = events
    .filter(event => roomById.has(event.room))
    .sort((a, b) => a.effTs - b.effTs || a.seq - b.seq || a.id.localeCompare(b.id))
  for (const event of ordered) {
    const room = roomById.get(event.room)!
    const matching = matchingEventSets(sets, room, event)
    let keep = false
    if (matching.length && eventCanBeKept(room, event)) {
      const keepAll = matching.some(set => set.keepAll.includes(event.sender))
      const roomCount = countByRoom.get(room.id) ?? 0
      const senderCount = senderByRoom.get(`${room.id}\n${event.sender}`) ?? 0
      const dayKey = `${room.id}\n${event.sender}\n${eventDay(event)}`
      const dayCount = dayBySender.get(dayKey) ?? 0
      const share = Math.max(KEPT_SHARE_FLOOR, Math.ceil((roomCount + 1) * KEPT_SHARE))
      keep = keepAll || room.kind !== 'server' || (senderCount < share && dayCount < KEPT_DAY_LIMIT)
      const size = eventBytes(event.wire)
      if (keep && (count + 1 > limits.dag.keptCap || bytes + size > limits.dag.keptBytes))
        keep = false
      if (keep) {
        count += 1
        bytes += size
        countByRoom.set(room.id, roomCount + 1)
        bytesByRoom.set(room.id, (bytesByRoom.get(room.id) ?? 0) + size)
        const senderKey = `${room.id}\n${event.sender}`
        senderByRoom.set(senderKey, senderCount + 1)
        dayBySender.set(dayKey, dayCount + 1)
        for (const set of matching) keptBySet.set(set.id, (keptBySet.get(set.id) ?? 0) + size)
      }
    }
    if (keep !== (event.kept === true)) {
      if (keep) await tx.objectStore('events').put({ ...event, kept: true })
      else {
        const { kept: _kept, ...without } = event
        await tx.objectStore('events').put(without)
      }
    }
  }
  await meta.put(count, KEPT_TOTAL)
  await meta.put(bytes, KEPT_BYTES)
  for (const [room, value] of countByRoom) await meta.put(value, keptRoomKey(room))
  for (const [room, value] of bytesByRoom) await meta.put(value, keptRoomBytesKey(room))
  for (const [key, value] of senderByRoom) {
    const [room, sender] = key.split('\n')
    await meta.put(value, keptSenderKey(room, sender))
  }
  for (const [key, value] of dayBySender) {
    const [room, sender, day] = key.split('\n')
    await meta.put(value, keptDayKey(room, sender, Number(day)))
  }
  for (const room of rooms) {
    const next = {
      ...room,
      keptCount: countByRoom.get(room.id) ?? 0,
      keptBytes: bytesByRoom.get(room.id) ?? 0,
    }
    await tx.objectStore('rooms').put(next)
  }
  for (const set of sets) {
    const bytes = keptBySet.get(set.id) ?? 0
    if (set.bytes !== bytes) await tx.objectStore('kept').put({ ...set, bytes })
  }
  return { count, bytes, sets }
}

export async function activateKeptSet(db: P2pDatabase, set: KeptRecord, limits: KeptLimits) {
  const tx = db.transaction(['kept', 'events', 'rooms', 'meta'], 'readwrite') as KeptTx
  await tx.objectStore('kept').put({ ...set, state: 'active' })
  const result = await rebuild(tx, limits)
  await tx.done
  return result
}

export async function removeKeptSet(db: P2pDatabase, id: string, limits: KeptLimits) {
  const tx = db.transaction(['kept', 'events', 'rooms', 'meta'], 'readwrite') as KeptTx
  await tx.objectStore('kept').delete(id)
  const result = await rebuild(tx, limits)
  await tx.done
  return result
}

export async function keptPolicy(db: P2pDatabase): Promise<KeptPolicy> {
  return policy(await db.getAll('kept'))
}

export async function keptStatus(db: P2pDatabase, limits: KeptLimits): Promise<KeptStatus> {
  const sets = await db.getAll('kept')
  const count = (await db.get('meta', KEPT_TOTAL)) as number | undefined
  const bytes = (await db.get('meta', KEPT_BYTES)) as number | undefined
  const rooms = (await db.getAll('rooms'))
    .map(room => ({
      room: room.id,
      count: room.keptCount ?? 0,
      bytes: room.keptBytes ?? 0,
    }))
    .filter(room => room.count || room.bytes)
  return {
    sets,
    count: count ?? 0,
    bytes: bytes ?? 0,
    keptCap: limits.dag.keptCap,
    keptBytes: limits.dag.keptBytes,
    remaining: Math.max(0, limits.dag.keptCap - (count ?? 0)),
    remainingBytes: Math.max(0, limits.dag.keptBytes - (bytes ?? 0)),
    rooms,
  }
}
