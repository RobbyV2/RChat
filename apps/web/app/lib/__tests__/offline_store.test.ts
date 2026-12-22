import assert from 'node:assert/strict'
import 'fake-indexeddb/auto'
import { expect, test } from 'bun:test'
import {
  eraseOfflineStore,
  offlineName,
  openOfflineStore,
  StaleCopy,
} from '../platform/web_offline_store'
import type { OfflineOwner, OfflineStore } from '../platform/offline_store'
import { DEFAULT_RETENTION } from '../offline/retention'
import { msg } from './fixtures'

const owner = (
  username: string,
  origin = 'https://a.test',
  instance = 'same-id'
): OfflineOwner => ({
  username,
  origin,
  instance,
  shared: false,
  signal: new AbortController().signal,
})

const append = async (store: OfflineStore, ids: number[]) =>
  store.apply('c:1', 'club', {
    version: await store.revision('c:1'),
    opened: 123,
    event: { kind: 'viewed', rows: ids.map(id => msg(id)) },
  })

test('account, scheme, discovery and host all bind an offline copy', async () => {
  const alpha = owner('alice')
  const stores = [
    alpha,
    owner('bob'),
    owner('alice', 'https://b.test'),
    owner('alice', 'http://a.test'),
    owner('alice', alpha.origin, 'different-id'),
  ]
  expect(new Set(stores.map(offlineName)).size).toBe(stores.length)
  expect(() => offlineName(owner('alice', 'https://a.test/bad'))).toThrow()
  const db = await openOfflineStore(alpha)
  try {
    await append(db, [1, 2, 3])
    for (const other of stores.slice(1)) {
      const isolated = await openOfflineStore(other)
      expect(await isolated.scope('c:1')).toBeNull()
      isolated.close()
    }
  } finally {
    db.close()
    for (const o of stores) await eraseOfflineStore(o)
  }
})

test('two writers retry concurrent local edits and stale history cannot restore a deletion', async () => {
  const o = owner('concurrent')
  const a = await openOfflineStore(o)
  const b = await openOfflineStore(o)
  try {
    const first = await append(a, [1, 2, 3])
    await Promise.all([
      a.apply('c:1', 'club', {
        event: { kind: 'live', rows: [msg(2, { content: 'new' })], deleted: [] },
      }),
      b.apply('c:1', 'club', { event: { kind: 'live', rows: [], deleted: [3] } }),
    ])
    const window = await b.window('c:1', 'c:1', { latest: true })
    expect(window.rows.map(row => row.content)).toEqual(['hi', 'new'])
    expect(window.gaps).toEqual([[1, 2]])
    const stale = () =>
      b.apply('c:1', 'club', {
        opened: 123,
        version: first!.ver,
        event: { kind: 'viewed', rows: [msg(3)] },
      })
    await assert.rejects(stale(), StaleCopy)
    await a.remove('c:1')
    await append(a, [10])
    await assert.rejects(stale(), StaleCopy)
    await a.clear()
    await assert.rejects(stale(), StaleCopy)
    expect(await b.list()).toEqual([])
  } finally {
    a.close()
    b.close()
    await eraseOfflineStore(o)
  }
})

test('the windows of a part stay sorted across compressed page boundaries', async () => {
  const o = owner('windows')
  const store = await openOfflineStore(o)
  try {
    const top = Array.from({ length: 901 }, (_, i) => msg(i + 1, { channel_id: null, dm_id: 17 }))
    const reply = msg(999, { channel_id: null, dm_id: 17, thread_root_id: 1 })
    await store.apply('d:17', null, {
      version: 0,
      opened: 2000,
      event: { kind: 'viewed', rows: [...top, reply] },
    })
    const around = await store.window('d:17', 'd:17', { around: 501 }, 5)
    expect(around.rows.map(m => m.id)).toEqual([499, 500, 501, 502, 503])
    const later = await store.window('d:17', 'd:17', { after: 500 }, 3)
    expect(later.rows.map(m => m.id)).toEqual([501, 502, 503])
    const earlier = await store.window('d:17', 'd:17', { before: 502 }, 3)
    expect(earlier.rows.map(m => m.id)).toEqual([499, 500, 501])
    expect((await store.window('d:17', 't:1', { latest: true })).rows).toEqual([reply])
    await store.apply('d:17', null, { event: { kind: 'live', rows: [], deleted: [1] } })
    expect((await store.window('d:17', 't:1', { latest: true })).rows).toEqual([])
    await store.trim(DEFAULT_RETENTION, 2000, 0)
    expect(await store.scope('d:17')).toBeNull()
  } finally {
    store.close()
    await eraseOfflineStore(o)
  }
})

test('ending the session closes every handle, including pending reads', async () => {
  const controller = new AbortController()
  const o = { ...owner('close'), signal: controller.signal }
  const store = await openOfflineStore(o)
  controller.abort()
  await assert.rejects(store.list())
  await assert.rejects(append(store, [1]))
  await assert.rejects(openOfflineStore(o))
  await eraseOfflineStore(o)
})

test('restore replacement is atomic and rejects invalid rows before clearing old text', async () => {
  const o = owner('restore')
  const store = await openOfflineStore(o)
  try {
    await append(store, [1, 2])
    await assert.rejects(
      store.replace(
        [
          {
            scope: 'c:1',
            server: 'club',
            rows: [msg(8, { channel_id: 99, dm_id: null })],
          },
        ],
        123,
        DEFAULT_RETENTION,
        () => {}
      ),
      /scope/
    )
    expect((await store.window('c:1', 'c:1', { latest: true })).rows.map(m => m.id)).toEqual([1, 2])

    await store.replace(
      [{ scope: 'd:2', server: null, rows: [msg(9, { channel_id: null, dm_id: 2 })] }],
      123,
      DEFAULT_RETENTION,
      () => {}
    )
    expect(await store.scope('c:1')).toBeNull()
    expect((await store.window('d:2', 'd:2', { latest: true })).rows.map(m => m.id)).toEqual([9])
  } finally {
    store.close()
    await eraseOfflineStore(o)
  }
})
