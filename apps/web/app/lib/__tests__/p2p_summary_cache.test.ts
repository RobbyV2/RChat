import { describe, expect, test } from 'bun:test'
import { sameSummary, toStored } from '../p2p/acl/summary'
import { cacheKey, metaOf, readCache, sumMemberKey, sumMembersOf } from '../p2p/dag'
import type { ServerCache } from '../p2p/db'
import { cachedSummary, saveCache } from '../p2p/server/load'
import type { ServerCtx } from '../p2p/server/context'
import {
  Hub,
  joinWithCode,
  makeMember,
  ManualClock,
  pump,
  restart,
  stopMember,
  type Member,
} from './p2p_server_net'

// A server's summary cache keeps each member under its own key: a save writes the top fields and
// only the members that changed, and reads back as the summary it was written from.

const save = (m: Member, room: string) => saveCache(m.servers as unknown as ServerCtx, room)

const written = async (m: Member, room: string, fn: () => Promise<void>) => {
  const proto = IDBObjectStore.prototype
  const { put, delete: remove } = proto
  const writes = { headers: 0, members: [] as string[], deletes: 0 }
  const member = (key: unknown): key is string =>
    typeof key === 'string' && key.startsWith(sumMembersOf(room))
  proto.put = function (value, key) {
    if (this.transaction.db.name === m.db) {
      if (key === cacheKey(room)) writes.headers++
      if (member(key)) writes.members.push(key)
    }
    return put.call(this, value, key)
  }
  proto.delete = function (key) {
    if (this.transaction.db.name === m.db && member(key instanceof IDBKeyRange ? key.lower : key))
      writes.deletes++
    return remove.call(this, key)
  }
  try {
    await fn()
  } finally {
    proto.put = put
    proto.delete = remove
  }
  return writes
}

describe('summary cache by member', () => {
  test('a restart keeps the cache and the next save writes only changed members', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    let a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const c = await makeMember(hub, 'Carol', clock)
    const room = await a.servers.create('Cached')
    await joinWithCode(clock, a, room, b)
    await joinWithCode(clock, a, room, c)
    await save(a, room)
    const back = cachedSummary(await readCache(metaOf(a.store.db), room))
    expect(back && sameSummary(back, a.servers.sumOf(room))).toBe(true)
    stopMember(a)
    const writes = await written(a, room, async () => {
      a = await restart(hub, a, clock)
    })
    expect(writes).toEqual({ headers: 0, members: [], deletes: 0 })
    expect(back && sameSummary(back, a.servers.sumOf(room))).toBe(true)
    // Bob changes his profile in the server: one member's entry.
    const { members } = await written(a, room, async () => {
      await b.servers.storage.setRoomProfile(room, { bio: 'hello' })
      await pump(
        clock,
        () => a.servers.sumOf(room).members[b.node.ik]?.profile?.bio === 'hello',
        'alice sees the bio',
        1_000
      )
      await save(a, room)
    })
    expect([...new Set(members)]).toEqual([sumMemberKey(room, b.node.ik)])
    const again = cachedSummary(await readCache(metaOf(a.store.db), room))
    expect(again && sameSummary(again, a.servers.sumOf(room))).toBe(true)
  }, 90_000)

  test('a cache written whole migrates to member keys on load', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const room = await a.servers.create('Older')
    const sum = a.servers.sumOf(room)
    const old = (await a.store.db.get('meta', cacheKey(room))) as ServerCache
    await a.store.db.put('meta', { ...old, split: undefined, sum: toStored(sum) }, cacheKey(room))
    await a.store.db.delete('meta', sumMemberKey(room, a.node.ik))
    const back = cachedSummary(await readCache(metaOf(a.store.db), room))
    expect(back && sameSummary(back, sum)).toBe(true)
    stopMember(a)
    const reopened = await restart(hub, a, clock)
    const migrated = await readCache(metaOf(reopened.store.db), room)
    expect(migrated?.split).toBe(true)
    expect(sameSummary(cachedSummary(migrated)!, sum)).toBe(true)
  }, 60_000)

  test('load restores a missing member and removes a stale member at the same count', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const room = await a.servers.create('Incomplete')
    const sum = a.servers.sumOf(room)
    await a.store.db.delete('meta', sumMemberKey(room, a.node.ik))
    await a.store.db.put('meta', toStored(sum.members[a.node.ik]), sumMemberKey(room, 'stale'))
    stopMember(a)
    const reopened = await restart(hub, a, clock)
    const back = cachedSummary(await readCache(metaOf(reopened.store.db), room))
    expect(back && sameSummary(back, sum)).toBe(true)
    expect(reopened.servers.myMembership(room)).toBe('join')
  }, 60_000)
})
