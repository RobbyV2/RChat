import 'fake-indexeddb/auto'
import { afterEach, beforeEach, describe, expect, test } from 'bun:test'
import { deleteDB, unwrap } from 'idb'
import { ready, unload } from '../p2p/core_load'
import { P2pStore } from '../p2p/db'
import { atomic } from '../p2p/store_adapter'
import { p2pWasm } from './helpers/p2p_core'

test('opening a database during a cold start waits for the schema', async () => {
  unload()
  const loading = ready(p2pWasm)
  const name = `cold-adapter-${Math.random()}`
  try {
    const store = await P2pStore.create(name)
    expect(await store.meta('schema')).toBe(12)
    store.close()
    await deleteDB(name)
  } finally {
    await loading
  }
})

describe('IndexedDB storage adapter', () => {
  let store: P2pStore
  let raw: IDBDatabase

  beforeEach(async () => {
    store = await P2pStore.create(`adapter-${Math.random()}`)
    raw = unwrap(store.sealing.stored)
  })

  afterEach(async () => {
    store.close()
    await deleteDB(store.name)
  })

  test('commits a batch across stores and reads in request order, including missing rows', async () => {
    const row = { id: 'event', room: 'r' }
    await atomic(raw, ['meta', 'dropped'], [], () => ({
      writes: [
        { store: 'meta', put: 4, key: 'count' },
        { store: 'dropped', put: row },
      ],
      result: null,
    }))
    const result = await atomic(
      raw,
      ['meta', 'dropped'],
      [
        { store: 'dropped', key: 'event' },
        { store: 'meta', key: 'missing' },
        { store: 'meta', key: 'count' },
      ],
      values => ({
        writes: [
          { store: 'dropped', delete: 'event' },
          { store: 'meta', key: 'count', put: Number(values[2]) + 1 },
        ],
        result: values,
      })
    )
    expect(result).toEqual([row, undefined, 4])
    expect(await store.db.get('dropped', 'event')).toBeUndefined()
    expect(await store.meta('count')).toBe(5)
  })

  test('an invalid second write rolls back the first', async () => {
    await store.setMeta('count', 4)
    await expect(
      atomic(raw, ['meta', 'dropped'], [{ store: 'meta', key: 'count' }], () => ({
        writes: [
          { store: 'meta', key: 'count', put: 5 },
          { store: 'dropped', put: { room: 'missing id' } },
        ],
        result: 5,
      }))
    ).rejects.toThrow()
    expect(await store.meta('count')).toBe(4)
    expect(await store.db.count('dropped')).toBe(0)
  })

  test('propagates a computation error and allows the next transaction to proceed', async () => {
    await store.setMeta('count', 1)
    await expect(
      store.updateMeta('count', () => {
        throw new Error('stale read')
      })
    ).rejects.toThrow('stale read')
    expect(await store.updateMeta('count', () => null)).toBe(1)
    expect(await store.meta('count')).toBe(1)
  })

  test('concurrent updates read each preceding commit', async () => {
    const updates = Array.from({ length: 20 }, () =>
      store.updateMeta('count', current => Number(current ?? 0) + 1)
    )
    expect(await Promise.all(updates)).toEqual(updates.map((_, i) => i + 1))
    expect(await store.meta('count')).toBe(updates.length)
  })
})
