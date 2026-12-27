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

test('a downloaded forum survives a restart with FAQ, tags, state, follows and private votes', async () => {
  const me = owner('forums')
  let store = await openDownloads(me)
  const config = {
    version: 2,
    default_reaction: null,
    guidelines: 'Read before posting',
    votes: 'updown' as const,
    tags: [{ id: 5, name: 'Help', color: null, emoji: null, moderated: false, position: 0 }],
  }
  const entry = (id: number) => ({
    id,
    faq_question: 'Opening hours?',
    vote: 1,
    follow: 'mentions' as const,
    post: {
      id,
      channel_id: 1,
      author: 'alice',
      title: 'A separate title',
      type: 'question' as const,
      created_at: id,
      last_activity_at: 10,
      reply_count: 1,
      tags: [5],
      closed: true,
      locked: true,
      archived: true,
      ups: 1,
      downs: 0,
      score: 1,
      pinned: 0,
      faq: 0,
      faq_question: null,
      following: null,
      mine: null,
      new: null,
      unread: null,
      answer_id: 4,
      solved: true,
      wiki: false,
      op_deleted: false,
    },
  })
  try {
    const empty = await store.start(target, 1, 0, null)
    const partial = await store.append(
      empty,
      [msg(4, { thread_root_id: 1 })],
      4,
      2,
      [],
      undefined,
      undefined,
      {
        config,
        entries: [{ id: 4, post: null, vote: -1, follow: null, faq_question: null }],
      }
    )
    store.close()
    store = await openDownloads(me)
    expect((await store.get(target.scope))?.pending?.forum).toEqual(config)
    const complete = await store.append(
      partial,
      [msg(1), msg(2, { expires_at: 5 }), msg(3)],
      null,
      3,
      [],
      undefined,
      m => m.id === 3,
      { config, entries: [entry(1), entry(2), entry(3)] }
    )
    expect(complete.saved?.omitted).toBe(2)
    store.close()
    store = await openDownloads(me)
    const copy = (await store.get(target.scope))!
    const { savedPosts } = await import('../offline/forum')
    expect(await savedPosts(store.scan(copy), true, 5, 50)).toEqual([entry(1)])
    expect(await savedPosts(store.scan(copy), true, 99, 50)).toEqual([])
    expect(await ids(store, copy, { text: 'separate TITLE' })).toEqual([1])
    expect(await ids(store, copy, { text: 'opening HOURS' })).toEqual([1])
    expect(await ids(store, copy, { pins: true })).toEqual([1])
    expect(await ids(store, copy, { post: 1 })).toEqual([1, 4])
    for await (const rows of store.scan(copy, { root: 1 }))
      expect(rows[0].offlineForum?.vote).toBe(-1)
    const changed = (await store.change(copy, [1], m => ({ ...m, pinned_at: 42 })))!
    expect(await savedPosts(store.scan(changed), true, null, 50)).toEqual([entry(1)])
    const pending = await store.start(target, 4, 0, changed)
    const refresh = await store.append(pending, [msg(5)], 5, 5, [], undefined, undefined, {
      config: { ...config, version: 3 },
      entries: [entry(5)],
    })
    expect(refresh.saved?.forum?.version).toBe(2)
    expect(refresh.pending?.forum?.version).toBe(3)
    expect(await savedPosts(store.scan(refresh), true, null, 50)).toEqual([entry(1)])
    const removed = (await store.change(refresh, [1], () => null, true))!
    expect(await ids(store, removed)).toEqual([])
    expect(await savedPosts(store.scan(removed), true, null, 50)).toEqual([])
    const denied = (await store.deny(removed))!
    await assert.rejects(savedPosts(store.scan(denied), true, null, 50), StaleCopy)
  } finally {
    store.close()
    await eraseDownloads(me)
  }
})

test('offline forum metadata cannot cross a page, channel or thread boundary', async () => {
  const { forumEntries } = await import('../offline/forum')
  const { throws } = await import('node:assert/strict')
  const reply = { id: 3, post: null, vote: -1, follow: null, faq_question: null }
  throws(() => forumEntries('c:1', [msg(2)], [reply]))
  throws(() => forumEntries('c:1', [msg(2), msg(3)], [reply, reply]))
  throws(() => forumEntries('d:1', [msg(3, { dm_id: 1, channel_id: null })], [reply]))
  throws(() => forumEntries('c:1', [msg(3)], [{ ...reply, vote: 5 }]))
  throws(() => forumEntries('c:1', [msg(3)], [{ ...reply, follow: 'all' }]))
})
