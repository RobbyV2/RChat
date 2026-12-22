import assert from 'node:assert/strict'
import 'fake-indexeddb/auto'
import { expect, test } from 'bun:test'
import { openDownloads, eraseDownloads, type DownloadStore } from '../platform/web_downloads'
import { openOfflineStore, eraseOfflineStore, StaleCopy } from '../platform/web_offline_store'
import type { OfflineOwner } from '../platform/offline_store'
import type { Download, LocalQuery } from '../offline/download'
import { DEFAULT_RETENTION, MIB } from '../offline/retention'
import { hashBlob } from '../sha256'
import { msg } from './fixtures'

const target = { scope: 'c:1', server: 'test', label: 'general', sensitive: false } as const
const owner = (username: string): OfflineOwner => ({
  username,
  shared: false,
  instance: 'test',
  device: 'home',
  origin: 'https://example.test',
  signal: new AbortController().signal,
})
async function ids(store: DownloadStore, d: Download, q?: LocalQuery) {
  const all: number[] = []
  for await (const rows of store.scan(d, q)) all.unshift(...rows.map(m => m.id))
  return all
}

test('a manual download resumes after restart, keeps its old generation during refresh and survives automatic cleanup', async () => {
  const me = owner('manual')
  let store = await openDownloads(me)
  const auto = await openOfflineStore(me)
  try {
    const empty = await store.start(target, 1, 0, null)
    const partial = await store.append(empty, [msg(3), msg(4, { content: '你好, world' })], 3, 2)
    await assert.rejects(store.append(partial, [msg(3)], null, 3))
    await assert.rejects(store.append(partial, [msg(1, { channel_id: 2 })], null, 3))
    store.close()
    store = await openDownloads(me)
    const resumed = (await store.get(target.scope))!
    expect(resumed.pending?.before).toBe(3)
    const complete = await store.append(resumed, [msg(1), msg(2, { expires_at: 10 })], null, 4)
    expect(complete.saved?.omitted).toBe(1)
    const refresh = await store.start(target, 5, 0, complete)
    const pending = await store.append(refresh, [msg(8)], 8, 6)
    expect(await ids(store, pending)).toEqual([1, 3, 4])
    expect(await ids(store, pending, { text: '你好, WORLD' })).toEqual([4])
    await auto.trim(DEFAULT_RETENTION, 10, 0)
    await auto.clear()
    const final = await store.append(pending, [msg(4, { content: 'updated' })], null, 7)
    expect(await ids(store, final)).toEqual([4, 8])
    expect(await ids(store, final, { text: 'world' })).toEqual([])
    await store.remove(final)
    await assert.rejects(store.append(pending, [], null, 8), StaleCopy)
    expect(await store.list()).toEqual([])
  } finally {
    store.close()
    auto.close()
    await eraseDownloads(me)
    await eraseOfflineStore(me)
  }
})

test('revocation, deleted roots and stale writers affect both generations of a copy', async () => {
  const me = owner('live')
  const a = await openDownloads(me)
  const b = await openDownloads(me)
  try {
    const d = await a.start(target, 1, 0, null)
    const page = await a.append(d, [msg(1), msg(2), msg(3, { thread_root_id: 1 })], null, 3)
    const refresh = await a.start(target, 4, 0, page)
    const mid = await a.append(refresh, [msg(3, { thread_root_id: 1 })], 3, 5)
    const changed = (await b.change(mid, [1], () => null, true))!
    expect(await ids(a, changed)).toEqual([2])
    expect(changed.pending?.held).toBe(0)
    await assert.rejects(a.append(mid, [msg(1)], null, 6), StaleCopy)
    const denied = (await b.deny(changed))!
    await assert.rejects(ids(a, changed), StaleCopy)
    await assert.rejects(ids(a, denied), StaleCopy)
    await a.remove(denied)
  } finally {
    a.close()
    b.close()
    await eraseDownloads(me)
  }
})

test('attachments have size and integrity checks, can be cleared separately, and never cross devices', async () => {
  const me = owner('files')
  const other = { ...me, device: 'work' }
  const a = await openDownloads(me)
  const b = await openDownloads(other)
  try {
    const d = await a.start(target, 1, MIB, null)
    const blob = new Blob(['verified'])
    const hash = await hashBlob(blob)
    const row = msg(1, {
      media: {
        id: 'a',
        filename: 'a.txt',
        kind: 'server',
        size: blob.size,
        mime: 'text/plain',
        sha256: hash,
        alt: null,
        expires_at: null,
        hoster: null,
        placeholder: null,
        removed: false,
        removed_by_author: false,
        spoiler: false,
      },
    })
    await assert.rejects(
      a.append(d, [row], null, 2, [{ id: 1, blob: new Blob(['tampered']), hash }])
    )
    const kept = await a.append(d, [row], null, 2, [{ id: 1, blob, hash }])
    expect(await (await a.file(kept, 1))!.text()).toBe('verified')
    expect(await b.list()).toEqual([])
    const cleared = (await a.clearFiles(kept))!
    expect(await a.file(cleared, 1)).toBeNull()
    expect(await ids(a, cleared)).toEqual([1])
  } finally {
    a.close()
    b.close()
    await eraseDownloads(me)
    await eraseDownloads(other)
  }
})
