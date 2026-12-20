import 'fake-indexeddb/auto'
import { afterEach, beforeEach, describe, expect, test } from 'bun:test'
import { deleteDB } from 'idb'
import {
  ancestorsAmong,
  evictionOrder,
  heldKey,
  nextHeads,
  oldestBodies,
  walkBack,
} from '../p2p/dag'
import { openP2pDb, type EventRecord, type P2pDatabase } from '../p2p/db'
import { candidates } from '../p2p/search'
import { purgeNames, readPurge } from '../p2p/purge'

const event = (id: string, depth: number, prev: string[] = []): EventRecord => {
  const core = {
    v: 1 as const,
    room: 'r',
    type: 'msg',
    sender: 'author',
    dev: 'device',
    ts: depth,
    depth,
    prev,
    ch: 'c',
  }
  return {
    id,
    depth,
    room: 'r',
    type: 'msg',
    sender: 'author',
    layer: 'c',
    effTs: depth,
    receivedAt: depth,
    seq: depth + 1,
    sortKey: id,
    redacted: false,
    wire: { ev: core, c: { body: id }, sig: 'sig' },
  }
}

describe('room history through the storage adapter', () => {
  let db: P2pDatabase
  beforeEach(async () => {
    db = await openP2pDb(`history-${Math.random()}`)
  })
  afterEach(async () => {
    db.close()
    await deleteDB(db.name)
  })

  test('late parents leave the deepest non-parent heads in a stable order', () => {
    const first = nextHeads(
      [
        { id: 'a', depth: 1 },
        { id: 'c', depth: 3 },
      ],
      'b',
      3,
      ['a'],
      false,
      2
    )
    expect(first).toEqual([
      { id: 'b', depth: 3 },
      { id: 'c', depth: 3 },
    ])
    expect(nextHeads(first, 'a', 1, [], true, 1)).toEqual([first[0]])
  })

  test('a cloned purge view retains its target rule', () => {
    const rule = readPurge({ range: { to: 10 } })!
    const target = { id: 'message', ts: 9, author: 'author', thread: null }
    expect(purgeNames(structuredClone(rule), 10, target)).toBe(true)
    expect(purgeNames(structuredClone(rule), 8, target)).toBe(false)
  })

  test('sync traverses purged parents, bounds work and stops at a known id', async () => {
    const a = event('a', 0)
    const b = event('b', 1, ['a'])
    const c = event('c', 2, ['b'])
    await db.put('events', a)
    await db.put('events', { ...b, purged: true, redacted: true, wire: { ...b.wire, c: null } })
    await db.put('events', c)
    const walk = (stop: string[], bytes: number, steps: number) =>
      walkBack(db, 'r', ['c'], stop, 3, bytes, steps)
    expect(await walk([], Infinity, 3)).toEqual({ events: [a, c], more: false })
    expect(await walk([], 1, 3)).toEqual({ events: [c], more: true })
    expect(await walk([], Infinity, 2)).toEqual({ events: [c], more: true })
    expect(await walk(['b'], Infinity, 3)).toEqual({ events: [c], more: false })
    expect(await ancestorsAmong(db, 'r', ['c'], new Set(['a', 'c']), 2)).toEqual(new Set(['c']))
    expect(await ancestorsAmong(db, 'r', ['c'], new Set(['a', 'c']), 3)).toEqual(
      new Set(['a', 'c'])
    )
  })

  test('eviction groups by sender, skips undelivered rows and reports recent restores separately', async () => {
    for (const [room, sender, n] of [
      ['a', 'me', 50],
      ['b', 'author', 5],
      ['c', 'author', 10],
      ['d', 'other', 12],
    ] as const)
      await db.put('meta', n, heldKey(room, sender))
    expect(await evictionOrder(db, null, 'me')).toEqual([
      { room: 'c', ik: 'author' },
      { room: 'b', ik: 'author' },
      { room: 'd', ik: 'other' },
      { room: 'a', ik: 'me' },
    ])
    await db.put('events', event('a', 0))
    await db.put('outbox', { id: 'a', room: 'r', created: 0, deliveredTo: [] })
    await db.put('events', { ...event('b', 1), back: 99 })
    await db.put('events', event('c', 2))
    const lim = { walk: 10, oldestBodies: 10, backGraceMs: 20 }
    expect(await oldestBodies(db, 'r', 'author', 1, 100, lim, { undelivered: true })).toEqual({
      ids: ['c'],
      late: ['b'],
      from: 'a',
      seen: 3,
    })
  })

  test('search intersects prefix and exact ranges, deduplicates and pages by the full sort key', async () => {
    for (const id of ['a', 'b', 'c']) {
      await db.put('search', '000', ['r', 'needle', id])
      await db.put('search', '000', ['r', 'needles', id])
      if (id !== 'c') await db.put('search', '000', ['r', 'in', id])
    }
    const first = await candidates(db, 'r', ['in', 'nee'], null, 1, 2)
    expect(first).toEqual({ list: [{ room: 'r', id: 'b', sk: '000.b' }], more: true })
    expect(await candidates(db, 'r', ['nee', 'in'], first.list[0].sk, 1, 2)).toEqual({
      list: [{ room: 'r', id: 'a', sk: '000.a' }],
      more: false,
    })
  })
})
