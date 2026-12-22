import 'fake-indexeddb/auto'
import { afterEach, describe, expect, test } from 'bun:test'
import { deleteDB } from 'idb'
import { activateKeptSet, keptStatus, removeKeptSet, type KeptLimits } from '../p2p/kept'
import { insertEvent, oldestBodies, purgeServer } from '../p2p/dag'
import { blankRoom } from '../p2p/dag'
import {
  KEPT_BYTES,
  KEPT_TOTAL,
  keptSenderKey,
  openP2pDb,
  type EventRecord,
  type KeptRecord,
  type P2pDatabase,
  type RoomRecord,
} from '../p2p/db'
import { LOCAL } from '../p2p/limits'
import type { CheckedWire } from '../p2p/event_v1'

const limits = (over: Partial<KeptLimits['dag']> = {}): KeptLimits => ({
  dag: { ...LOCAL.dag, ...over },
})

const set = (id: string, room: string, kind: KeptRecord['kind'], channel?: string): KeptRecord => ({
  id,
  identity: { local: 'local', ik: 'ik', name: 'Alice', epoch: 1 },
  account: 'account',
  room,
  kind,
  name: 'Kept',
  ...(channel === undefined ? {} : { channel }),
  owners: [],
  generation: 1,
  state: 'active',
  keepAll: [],
  started: 0,
  synced: null,
  held: 0,
  bytes: 0,
})

const dmEvent = (id: string, room: string, sender: string, ts: number): EventRecord => ({
  id,
  room,
  type: 'msg',
  sender,
  wire: {
    ev: { v: 1, room, type: 'msg', sender, dev: sender, ts, depth: ts, prev: [], ch: 'dm' },
    c: { body: id },
    sig: 'sig',
  } as unknown as EventRecord['wire'],
  depth: ts,
  effTs: ts,
  sortKey: id,
  receivedAt: ts,
  seq: ts + 1,
  redacted: false,
})

const serverEvent = (
  id: string,
  room: string,
  sender: string,
  channel: string,
  ts: number
): EventRecord => ({
  id,
  room,
  type: 'msg',
  sender,
  layer: 'c',
  chan: channel,
  wire: {
    ev: {
      v: 2,
      srv: room,
      t: 'msg',
      L: 'c',
      a: sender,
      dev: sender,
      seq: ts + 1,
      ts,
      prev: [],
      ch: channel,
    },
    c: { body: id, ch: channel },
    sig: 'sig',
  } as unknown as EventRecord['wire'],
  depth: ts,
  effTs: ts,
  sortKey: id,
  receivedAt: ts,
  seq: ts + 1,
  redacted: false,
})

const putRoom = async (db: P2pDatabase, room: RoomRecord) => db.put('rooms', room)

describe('kept history accounting', () => {
  let db: P2pDatabase | undefined

  afterEach(async () => {
    if (!db) return
    const name = db.name
    db.close()
    db = undefined
    await deleteDB(name)
  })

  test('DM sets have their own count and bytes and release both when removed', async () => {
    db = await openP2pDb(`kept-dm-${Math.random()}`)
    await putRoom(db, { ...blankRoom('dm', 'peer', 0), kind: 'dm' })
    await db.put('events', dmEvent('one', 'dm', 'peer', 1))
    await db.put('events', dmEvent('two', 'dm', 'peer', 2))
    await activateKeptSet(db, set('dm:dm', 'dm', 'dm'), limits())

    const first = await keptStatus(db, limits())
    expect(first.count).toBe(2)
    expect(first.bytes).toBeGreaterThan(0)
    expect(await db.get('meta', KEPT_TOTAL)).toBe(2)
    expect(await db.get('meta', KEPT_BYTES)).toBe(first.bytes)
    expect((await db.get('rooms', 'dm'))?.keptCount).toBe(2)
    expect((await db.get('events', 'one'))?.kept).toBe(true)

    await removeKeptSet(db, 'dm:dm', limits())
    expect(await db.get('meta', KEPT_TOTAL)).toBe(0)
    expect(await db.get('meta', KEPT_BYTES)).toBe(0)
    expect((await db.get('rooms', 'dm'))?.keptCount).toBe(0)
    expect((await db.get('events', 'one'))?.kept).toBeUndefined()
  })

  test('all DMs and a server channel are accounted independently', async () => {
    db = await openP2pDb(`kept-scopes-${Math.random()}`)
    await putRoom(db, { ...blankRoom('dm-a', 'a', 0), kind: 'dm' })
    await putRoom(db, { ...blankRoom('dm-b', 'b', 0), kind: 'dm' })
    await putRoom(db, { ...blankRoom('server', '', 0), kind: 'server' })
    await db.put('events', dmEvent('a', 'dm-a', 'a', 1))
    await db.put('events', dmEvent('b', 'dm-b', 'b', 2))
    await db.put('events', serverEvent('c1', 'server', 'sender', 'one', 3))
    await db.put('events', serverEvent('c2', 'server', 'sender', 'two', 4))

    await activateKeptSet(db, set('dms', '', 'dms'), limits())
    await activateKeptSet(db, set('chan:server:one', 'server', 'server', 'one'), limits())

    expect((await db.get('events', 'a'))?.kept).toBe(true)
    expect((await db.get('events', 'b'))?.kept).toBe(true)
    expect((await db.get('events', 'c1'))?.kept).toBe(true)
    expect((await db.get('events', 'c2'))?.kept).toBeUndefined()
    expect((await keptStatus(db, limits())).count).toBe(3)
  })

  test('kept cap rejects a new DM event without entering automatic history', async () => {
    db = await openP2pDb(`kept-cap-${Math.random()}`)
    await putRoom(db, { ...blankRoom('dm', 'peer', 0), kind: 'dm' })
    await activateKeptSet(db, set('dm:dm', 'dm', 'dm'), limits({ keptCap: 1 }))
    const first = dmEvent('first', 'dm', 'peer', 0)
    const second = dmEvent('second', 'dm', 'peer', 1)
    const ctx = {
      me: 'me',
      peer: 'peer',
      lim: { ...LOCAL.dag, roomCap: 10, totalCap: 10, keptCap: 1 },
    }
    expect(
      (await insertEvent(db, first.id, first.wire as unknown as CheckedWire, 1, ctx)).status
    ).toBe('new')
    ;(second.wire.ev as unknown as { prev: string[] }).prev = ['first']
    const result = await insertEvent(db, second.id, second.wire as unknown as CheckedWire, 2, ctx)
    expect(result).toEqual({ status: 'full', why: 'events' })
    expect(await db.get('meta', KEPT_TOTAL)).toBe(1)
    expect(await db.get('events', 'second')).toBeUndefined()
  })

  test('kept bodies are skipped by eviction and release accounting on purge', async () => {
    db = await openP2pDb(`kept-purge-${Math.random()}`)
    const room = { ...blankRoom('server', '', 0), kind: 'server' as const }
    await putRoom(db, room)
    await db.put('events', serverEvent('kept', 'server', 'sender', 'one', 1))
    await activateKeptSet(db, set('room:server', 'server', 'server'), limits())
    expect((await oldestBodies(db, 'server', 'sender', 1e9, 100, LOCAL.dag)).ids).toEqual([])

    await purgeServer(db, 'server', ['kept'], 'me', 'evict')
    expect(await db.get('meta', KEPT_TOTAL)).toBe(0)
    expect((await db.get('events', 'kept'))?.kept).toBeUndefined()
    expect((await db.get('events', 'kept'))?.purged).toBe(true)
  })

  test('a sender past the protected share is left automatic', async () => {
    db = await openP2pDb(`kept-share-${Math.random()}`)
    await putRoom(db, { ...blankRoom('server', '', 0), kind: 'server' })
    await db.put('meta', 10_000, keptSenderKey('server', 'flooder'))
    await db.put('meta', 10_000, 'kroom\nserver')
    await db.put('meta', 10_000, KEPT_TOTAL)
    const keptSet = set('room:server', 'server', 'server')
    await db.put('kept', keptSet)
    const event = serverEvent('flood', 'server', 'flooder', 'one', 1)
    const { decideKept } = await import('../p2p/kept')
    const decision = await decideKept(
      { get: key => db!.get('meta', key) },
      [keptSet],
      (await db.get('rooms', 'server'))!,
      event,
      100,
      limits()
    )
    expect(decision).toMatchObject({ matched: true, keep: false, automatic: true })
  })
})
