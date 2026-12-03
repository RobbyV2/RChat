import { flush } from './helpers/test_clock'
import { afterEach, beforeEach, describe, expect, test } from 'bun:test'
import { setBlobs, type BlobStore } from '../platform'
import { webBlobs } from '../platform/web_blobs'
import { PaletteIndex, type IndexDoc } from '../palette_index'
import { docVisible, messageDoc, paletteIndex, startIndexSync } from '../palette_sync'
import { useStore } from '../store'
import { client } from '../client/client'
import { featureAt } from '../place/feature'
import { HostedDm } from '../place/place'
import { search, type Search, type SearchFilters } from '../place/search'
import { PLACEHOLDER, type Shown } from '../e2ee/content'
import type { Inner } from '../e2ee/envelope'
import { INDEX_OFF, SEALED_NOTE, SEARCH_OFF, dmHits, sealedDm } from '../e2ee/search'
import { E2EE_PREFS, parseE2eePrefs } from '../e2ee/prefs'
import type { Message } from '../types'
import { dmWith, me, media, memoryStorage, msg, user } from './fixtures'
import { Secret } from '../secret'
import { LOCAL } from '../p2p/limits'

const g = globalThis as unknown as Record<string, unknown>
const real = { fetch: globalThis.fetch, window: g.window, document: g.document }

const sealed = (id: number, over: Partial<Message> = {}) =>
  msg(id, {
    channel_id: null,
    dm_id: 9,
    content: PLACEHOLDER,
    author: user('bob'),
    e2ee: { group: 'g', epoch: 1, sender_leaf: 0, timer: 0, env: '', frank: '', device: 'd' },
    ...over,
  } as Partial<Message>)

const opened = (text: string): Shown => ({
  kind: 'ok',
  text,
  inner: { k: 'msg', text } as unknown as Inner,
  mismatch: false,
})

const doc = (id: number, over: Partial<IndexDoc> = {}): IndexDoc => ({
  id: `m${id}`,
  kind: 'message',
  bucket: 'd9',
  source: 'instance',
  server: null,
  channel: null,
  dm: 9,
  thread: null,
  msg: id,
  author: 'bob',
  name: 'Bob',
  text: `message ${id}`,
  at: id,
  ...over,
})

const FILTERS: SearchFilters = {
  q: '',
  from: '',
  channel: '',
  hasFile: false,
  beforeTs: null,
  afterTs: null,
}

describe('the DM matcher', () => {
  const docs = [
    doc(1, { text: 'meet at the harbour', at: 100 }),
    doc(2, { text: 'Harbor lights', author: 'alice', name: 'Alice', at: 200 }),
    doc(3, { text: 'harbour again', at: 300, dm: 8 }),
    doc(4, { text: 'café harbour', at: 400 }),
  ]
  const ids = (f: Partial<SearchFilters>, file: (id: number) => boolean = () => false) =>
    dmHits(
      docs,
      9,
      { ...FILTERS, ...f },
      id => (file(id) ? msg(id, { media: media() }) : msg(id)),
      LOCAL.search
    ).map(d => d.msg)

  test('every word, prefixes past three letters, marks folded, newest first, one DM', () => {
    expect(ids({ q: 'harb' })).toEqual([4, 2, 1])
    expect(ids({ q: 'harbour' })).toEqual([4, 1])
    expect(ids({ q: 'cafe harb' })).toEqual([4])
    expect(ids({ q: 'at' })).toEqual([1])
    expect(ids({ q: '' })).toEqual([])
  })

  test('author, dates and files narrow it', () => {
    expect(ids({ q: 'harb', from: '@alice' })).toEqual([2])
    expect(ids({ q: 'harb', from: 'Bo' })).toEqual([4, 1])
    expect(ids({ q: 'harb', afterTs: 100, beforeTs: 400 })).toEqual([2])
    expect(ids({ hasFile: true }, () => true)).toEqual([4, 2, 1])
    expect(ids({ q: 'harb', hasFile: true }, () => false)).toEqual([])
  })
})

describe('the search setting', () => {
  test('is off by default and read defensively', () => {
    expect(E2EE_PREFS.search).toBe(false)
    expect(parseE2eePrefs(JSON.stringify({ v: 1, search: true })).search).toBe(true)
    expect(parseE2eePrefs(JSON.stringify({ v: 1, search: 'yes' })).search).toBe(false)
    expect(parseE2eePrefs('{').search).toBe(false)
  })
})

describe('the index', () => {
  test('never saves the opened text of an encrypted message', async () => {
    const data = new Map<string, Blob>()
    const store = {
      put: async (k: string, b: Blob) => void data.set(k, b),
      remove: async (k: string) => void data.delete(k),
    } as unknown as BlobStore
    const ix = new PaletteIndex(1e9)
    ix.add([doc(1, { text: 'plain walrus' }), doc(2, { text: 'sealed walrus', memory: true })])
    expect(
      ix
        .search('walrus')
        .map(h => h.doc.id)
        .sort()
    ).toEqual(['m1', 'm2'])
    await ix.save(store, 'p:')
    const saved = await data.get(`p:d9`)?.text()
    expect(saved).toContain('plain walrus')
    expect(saved).not.toContain('sealed')
    ix.remove(['m1'])
    await ix.save(store, 'p:')
    expect(data.has('p:d9')).toBe(false)
  })
})

describe('encrypted DMs', () => {
  let stop: (() => void) | null = null
  const st = () => useStore.getState()
  const ids = (q: string) =>
    (paletteIndex()?.search(q, { visible: d => docVisible(st(), d) }) ?? []).map(h => h.doc.id)
  const list = [
    msg(4, { channel_id: null, dm_id: 9, content: 'plain otter', author: user('bob') }),
    sealed(5),
    sealed(6),
  ]
  const setPrefs = (search: boolean) =>
    useStore.setState(s => ({ e2ee: { ...s.e2ee, prefs: { ...s.e2ee.prefs, search } } }))
  const show = (shown: Record<number, Shown>) =>
    useStore.setState(s => ({ e2ee: { ...s.e2ee, shown } }))

  beforeEach(() => {
    const data = new Map<string, Blob>()
    setBlobs({
      put: async (k: string, b: Blob) => void data.set(k, b),
      get: async (k: string) => data.get(k) ?? null,
      remove: async (k: string) => void data.delete(k),
      clear: async () => data.clear(),
    } as unknown as BlobStore)
    Object.assign(globalThis, { localStorage: memoryStorage })
    g.window = { location: { pathname: '/', href: 'http://x/', origin: 'http://x' } }
    g.document = {
      visibilityState: 'visible',
      addEventListener: () => {},
      removeEventListener: () => {},
    }
    globalThis.fetch = (async () => new Response('[]')) as unknown as typeof fetch
    memoryStorage.setItem(
      'rchat_palette:alice',
      JSON.stringify({ v: 1, used: {}, index: 'loaded' })
    )
    useStore.setState({
      token: Secret.of('tok'),
      me: me('alice'),
      guest: false,
      guestServers: [],
      servers: {},
      dms: [dmWith(9, user('bob'))],
      blocked: {},
      members: {},
      memberInfo: {},
      messages: { d9: list },
    })
    stop = startIndexSync()
  })

  afterEach(() => {
    stop?.()
    stop = null
    setBlobs(webBlobs)
    globalThis.fetch = real.fetch
    g.window = real.window
    g.document = real.document
    memoryStorage.clear()
    useStore.setState(s => ({
      token: null,
      me: null,
      messages: {},
      dms: [],
      e2ee: { ...s.e2ee, prefs: E2EE_PREFS, shown: {}, notes: {} },
    }))
  })

  test('the placeholder is never indexed, and opened text only with search on', async () => {
    await flush()
    expect(ids('otter')).toEqual(['m4'])
    expect(ids('encrypted')).toEqual([])
    show({ 5: opened('secret narwhal'), 6: opened('hidden narwhal') })
    expect(ids('narwhal')).toEqual([])
    expect(messageDoc(st(), 'd9', list[1], null)).toBeNull()
    setPrefs(true)
    expect(ids('narwhal').sort()).toEqual(['m5', 'm6'])
    expect(messageDoc(st(), 'd9', list[1], null)?.memory).toBe(true)
    expect(ids('encrypted')).toEqual([])
    setPrefs(false)
    expect(ids('narwhal')).toEqual([])
    expect(paletteIndex()?.where(d => d.memory === true)).toEqual([])
    setPrefs(true)
    expect(ids('narwhal').sort()).toEqual(['m5', 'm6'])
  })

  test('an expired message and forgotten keys leave the index', async () => {
    setPrefs(true)
    show({ 5: opened('secret narwhal'), 6: opened('hidden narwhal') })
    await flush()
    expect(ids('narwhal').sort()).toEqual(['m5', 'm6'])
    // Message 6 expires: it leaves the list and what it showed is forgotten.
    useStore.setState({ messages: { d9: list.slice(0, 2) } })
    show({ 5: opened('secret narwhal') })
    expect(ids('narwhal')).toEqual(['m5'])
    // Forget keys older than...: every opened message is opened again, this one fails.
    show({})
    expect(ids('narwhal')).toEqual([])
    show({ 5: { kind: 'failed', reason: 'missing_epoch' } })
    expect(ids('narwhal')).toEqual([])
  })

  test('the search panel of an encrypted DM looks on this device only', async () => {
    const asked: unknown[] = []
    useStore.setState({
      searchRun: async (...a: unknown[]) => void asked.push(a),
    } as never)
    const f = featureAt(search, HostedDm.open(client.shown(), 9)) as Search
    expect(sealedDm(st(), 9)).toBe(true)
    expect(f.state.get().off).toBe(SEARCH_OFF)
    f.run({ ...FILTERS, q: 'narwhal' }, true)
    setPrefs(true)
    show({ 5: opened('secret narwhal') })
    await flush()
    expect(f.state.get().off).toBeNull()
    expect(f.state.get().note).toBe(SEALED_NOTE)
    f.run({ ...FILTERS, q: 'narwhal' }, true)
    expect(f.state.get().hits.map(h => [h.key, h.content, h.author?.kind])).toEqual([
      ['m5', 'secret narwhal', 'account'],
    ])
    f.run({ ...FILTERS, q: 'otter' }, true)
    expect(f.state.get().hits.map(h => h.key)).toEqual(['m4'])
    client.shown().indexer.setIndexModeNow('off')
    expect(f.state.get().off).toBe(INDEX_OFF)
    expect(asked).toEqual([])
  })

  test('a DM without encrypted messages searches the instance', () => {
    const asked: unknown[] = []
    useStore.setState({
      messages: { d9: [list[0]] },
      searchRun: async (...a: unknown[]) => void asked.push(a),
    } as never)
    const f = featureAt(search, HostedDm.open(client.shown(), 9)) as Search
    expect(sealedDm(st(), 9)).toBe(false)
    f.run({ ...FILTERS, q: 'otter' }, true)
    expect(asked.length).toBe(1)
  })
})
