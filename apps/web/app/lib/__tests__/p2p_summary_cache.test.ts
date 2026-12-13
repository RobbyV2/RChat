import { describe, expect, test } from 'bun:test'
import { sameSummary, toStored } from '../p2p/acl/summary'
import { cacheKey, metaOf, readCache, sumMembersOf } from '../p2p/dag'
import type { ServerCache } from '../p2p/db'
import { cachedSummary, saveCache } from '../p2p/server/load'
import type { ServerCtx } from '../p2p/server/context'
import { Hub, joinWithCode, makeMember, ManualClock, pump, type Member } from './p2p_server_net'

// A server's summary cache keeps each member under its own key: a save writes the top fields and
// only the members that changed, and reads back as the summary it was written from.

const save = (m: Member, room: string) => saveCache(m.servers as unknown as ServerCtx, room)

// Member keys written while `fn` runs.
const written = async (fn: () => Promise<void>) => {
  type Put = (this: unknown, v: unknown, k?: unknown) => unknown
  const proto = (globalThis as unknown as { IDBObjectStore: { prototype: { put: Put } } })
    .IDBObjectStore.prototype
  const put = proto.put
  const keys: string[] = []
  proto.put = function (this: unknown, v: unknown, k?: unknown) {
    if (typeof k === 'string' && k.startsWith('summ\n')) keys.push(k)
    return put.call(this, v, k)
  }
  try {
    await fn()
  } finally {
    proto.put = put
  }
  return keys
}

describe('summary cache by member', () => {
  test('a save writes the members that changed, and reads back whole', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const c = await makeMember(hub, 'Carol', clock)
    const room = await a.servers.create('Cached')
    await joinWithCode(clock, a, room, b)
    await joinWithCode(clock, a, room, c)
    await save(a, room)
    const back = cachedSummary(await readCache(metaOf(a.store.db), room))
    expect(back && sameSummary(back, a.servers.sumOf(room))).toBe(true)
    // Bob changes his name in the server: one member's entry.
    const keys = await written(async () => {
      await b.servers.storage.setRoomProfile(room, { bio: 'hello' })
      await pump(
        clock,
        () => a.servers.sumOf(room).members[b.node.ik]?.profile?.bio === 'hello',
        'alice sees the bio',
        1_000
      )
      await save(a, room)
    })
    expect([...new Set(keys)]).toEqual([`${sumMembersOf(room)}${b.node.ik}`])
    const again = cachedSummary(await readCache(metaOf(a.store.db), room))
    expect(again && sameSummary(again, a.servers.sumOf(room))).toBe(true)
  }, 90_000)

  test('a cache written whole, as an older build writes it, reads as well', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const room = await a.servers.create('Older')
    const sum = a.servers.sumOf(room)
    const old = (await a.store.db.get('meta', cacheKey(room))) as ServerCache
    await a.store.db.put('meta', { ...old, split: undefined, sum: toStored(sum) }, cacheKey(room))
    const back = cachedSummary(await readCache(metaOf(a.store.db), room))
    expect(back && sameSummary(back, sum)).toBe(true)
  }, 60_000)
})
