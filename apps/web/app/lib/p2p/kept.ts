import type { IDBPTransaction } from 'idb'
import {
  KEPT_BYTES,
  KEPT_DM_BYTES,
  KEPT_DM_TOTAL,
  KEPT_SERVER_BYTES,
  KEPT_SERVER_TOTAL,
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

const scopeMatches = (set: KeptRecord, room: Pick<RoomRecord, 'id' | 'kind'>, channel?: string) => {
  if (set.kind === 'dms') return room.kind === 'dm'
  if (set.kind === 'dm') return room.kind === 'dm' && set.room === room.id
  return (
    room.kind === 'server' &&
    set.room === room.id &&
    (set.channel === undefined || set.channel === channel)
  )
}

export const policy = (sets: readonly KeptRecord[]): KeptPolicy => ({ sets: active(sets) })

export const matchesSet = (
  set: KeptRecord,
  room: Pick<RoomRecord, 'id' | 'kind'>,
  channel?: string
) => {
  if (set.state !== 'active') return false
  return scopeMatches(set, room, channel)
}

export const matchingSets = (
  sets: readonly KeptRecord[],
  room: Pick<RoomRecord, 'id' | 'kind'>,
  channel?: string
) => sets.filter(set => matchesSet(set, room, channel))

const matchingHeldSets = (
  sets: readonly KeptRecord[],
  room: Pick<RoomRecord, 'id' | 'kind'>,
  channel?: string
) => sets.filter(set => scopeMatches(set, room, channel))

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
  const ts = typeof wireTs === 'number' ? wireTs : event.effTs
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
    const share = Math.max(KEPT_SHARE_FLOOR, count * KEPT_SHARE)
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
  room: Pick<RoomRecord, 'id' | 'kind' | 'keptCount' | 'keptBytes'>,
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
  if (room.kind === 'server') {
    await move(KEPT_SERVER_TOTAL, count)
    await move(KEPT_SERVER_BYTES, bytes)
  } else {
    await move(KEPT_DM_TOTAL, count)
    await move(KEPT_DM_BYTES, bytes)
  }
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

export async function moveKeptSets(
  store: {
    get(id: string): Promise<KeptRecord | undefined>
    put(value: KeptRecord): Promise<unknown>
  },
  sets: readonly KeptRecord[],
  room: Pick<RoomRecord, 'id' | 'kind'>,
  channel: string | undefined,
  count: number,
  bytes: number
) {
  if (!count && !bytes) return
  for (const set of matchingHeldSets(sets, room, channel)) {
    const current = await store.get(set.id)
    if (!current) continue
    await store.put({
      ...current,
      held: Math.max(0, (current.held ?? 0) + count),
      bytes: Math.max(0, (current.bytes ?? 0) + bytes),
    })
  }
}

export async function releaseKept(
  meta: { get(key: string): Promise<unknown>; put(value: unknown, key: string): Promise<unknown> },
  store: {
    get(id: string): Promise<KeptRecord | undefined>
    put(value: KeptRecord): Promise<unknown>
  },
  sets: readonly KeptRecord[],
  room: Pick<RoomRecord, 'id' | 'kind' | 'keptCount' | 'keptBytes'>,
  event: Pick<EventRecord, 'kept' | 'sender' | 'wire' | 'chan'>
) {
  if (!event.kept) return false
  const size = eventBytes(event.wire)
  const eventTs = (event.wire as { ev?: { ts?: unknown } }).ev?.ts
  await moveKept(
    meta,
    room,
    event.sender,
    typeof eventTs === 'number' ? eventTs : undefined,
    -1,
    -size
  )
  await moveKeptSets(store, sets, room, event.chan, -1, -size)
  return true
}

type KeptTx = IDBPTransaction<P2pSchema, ('kept' | 'events' | 'rooms' | 'meta')[], 'readwrite'>

const matchingEventSets = (sets: readonly KeptRecord[], room: RoomRecord, event: EventRecord) =>
  matchingSets(sets, room, event.chan)

// Reclassifies all existing rows after a set is changed. This is deliberately a single transaction
// so a restart cannot leave the kept marker and the counters disagree.
async function rebuild(tx: KeptTx, limits: KeptLimits) {
  const sets = await tx.objectStore('kept').getAll()
  const admitting = active(sets)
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
      key.startsWith('kday\n') ||
      key === KEPT_DM_TOTAL ||
      key === KEPT_DM_BYTES ||
      key === KEPT_SERVER_TOTAL ||
      key === KEPT_SERVER_BYTES
    )
      await meta.delete(key)
  }

  const countByRoom = new Map<string, number>()
  const bytesByRoom = new Map<string, number>()
  const senderByRoom = new Map<string, number>()
  const dayBySender = new Map<string, number>()
  const countBySet = new Map<string, number>()
  const bytesBySet = new Map<string, number>()
  let count = 0
  let bytes = 0
  let dmCount = 0
  let dmBytes = 0
  let serverCount = 0
  let serverBytes = 0
  const ordered = events
    .filter(event => roomById.has(event.room))
    .sort((a, b) => a.effTs - b.effTs || a.seq - b.seq || a.id.localeCompare(b.id))
  for (const event of ordered) {
    const room = roomById.get(event.room)!
    const matching = matchingEventSets(admitting, room, event)
    const heldMatching = matchingHeldSets(sets, room, event.chan)
    let keep = false
    if (
      (matching.length || (event.kept === true && heldMatching.length)) &&
      eventCanBeKept(room, event)
    ) {
      const retain = event.kept === true && !matching.length && heldMatching.length > 0
      const keepAll = matching.some(set => set.keepAll.includes(event.sender))
      const roomCount = countByRoom.get(room.id) ?? 0
      const senderCount = senderByRoom.get(`${room.id}\n${event.sender}`) ?? 0
      const dayKey = `${room.id}\n${event.sender}\n${eventDay(event)}`
      const dayCount = dayBySender.get(dayKey) ?? 0
      const share = Math.max(KEPT_SHARE_FLOOR, roomCount * KEPT_SHARE)
      keep =
        retain ||
        keepAll ||
        room.kind !== 'server' ||
        (senderCount < share && dayCount < KEPT_DAY_LIMIT)
      const size = eventBytes(event.wire)
      if (keep && (count + 1 > limits.dag.keptCap || bytes + size > limits.dag.keptBytes))
        keep = false
      if (keep) {
        count += 1
        bytes += size
        if (room.kind === 'dm') {
          dmCount += 1
          dmBytes += size
        } else if (room.kind === 'server') {
          serverCount += 1
          serverBytes += size
        }
        countByRoom.set(room.id, roomCount + 1)
        bytesByRoom.set(room.id, (bytesByRoom.get(room.id) ?? 0) + size)
        const senderKey = `${room.id}\n${event.sender}`
        senderByRoom.set(senderKey, senderCount + 1)
        dayBySender.set(dayKey, dayCount + 1)
        for (const set of heldMatching) {
          countBySet.set(set.id, (countBySet.get(set.id) ?? 0) + 1)
          bytesBySet.set(set.id, (bytesBySet.get(set.id) ?? 0) + size)
        }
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
  await meta.put(dmCount, KEPT_DM_TOTAL)
  await meta.put(dmBytes, KEPT_DM_BYTES)
  await meta.put(serverCount, KEPT_SERVER_TOTAL)
  await meta.put(serverBytes, KEPT_SERVER_BYTES)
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
  const nextSets = sets.map(set => {
    const held = countBySet.get(set.id) ?? 0
    const bytes = bytesBySet.get(set.id) ?? 0
    return { ...set, held, bytes }
  })
  for (const [i, set] of nextSets.entries()) {
    if (set.held !== sets[i].held || set.bytes !== sets[i].bytes)
      await tx.objectStore('kept').put(set)
  }
  return { count, bytes, sets: nextSets }
}

export async function activateKeptSet(db: P2pDatabase, set: KeptRecord, limits: KeptLimits) {
  return reconcileKeptSet(db, { ...set, state: 'active' }, limits)
}

export async function reconcileKeptSet(db: P2pDatabase, set: KeptRecord, limits: KeptLimits) {
  const tx = db.transaction(['kept', 'events', 'rooms', 'meta'], 'readwrite') as KeptTx
  await tx.objectStore('kept').put(set)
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
