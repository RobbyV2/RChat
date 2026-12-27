import 'fake-indexeddb/auto'
import { expect, test } from 'bun:test'
import type { LetterThread } from '../api/gen'
import { checkedCopy, matchingMessages, plainCopy } from '../offline/letter_copy'
import { peerCopy } from '../offline/peer_letters'
import { openLetters, eraseLetters } from '../platform/web_letters'
import type { OfflineOwner } from '../platform/offline_store'
import { P2pStore, removeP2pDb } from '../p2p/db'
import { signMessage } from '../p2p/letters/objects'
import { land } from '../p2p/letters/store'
import { Hub, makeNode } from './p2p_net'

const cid = 'A'.repeat(43)
const message = {
  author: 'alice',
  bcc: ['blind@other.example'],
  cc: [],
  to: ['bob'],
  subject: 'Event',
  body: 'Plan for Sunday',
  id: cid,
  cid,
  parent: null,
  reasons: 'to',
  request: false,
  hidden: false,
  read: true,
  from: 'alice',
  ts: 1,
  mixed_salt: null,
  sealed: null,
  snapshots: [
    {
      file_start: 0,
      source: 'C'.repeat(43),
      id: 'B'.repeat(43),
      author: 'carol',
      forwarder: 'alice',
      ts: 1,
      subject: 'Train',
      body: 'Station 3',
      files: [{ name: 'private.jpg', root: 'unavailable', size: 100 }],
    },
  ],
}
const thread: LetterThread = {
  cid,
  folder: 'inbox',
  subject: 'Event',
  pinned: false,
  muted: false,
  unread: 0,
  snooze_until: null,
  follow_up_at: null,
  messages: [message],
}
const device = (over: Partial<OfflineOwner> = {}): OfflineOwner => ({
  origin: 'https://one.example',
  username: 'bob',
  instance: 'main',
  device: 'personal',
  signal: new AbortController().signal,
  shared: false,
  ...over,
})

test('downloaded text keeps readable messages and quotes without private envelopes or attachment handles', () => {
  const stored = plainCopy(thread, 123)!
  expect(matchingMessages(stored, 'sUndAy').length).toBe(1)
  expect(matchingMessages(stored, 'station 3').length).toBe(1)
  for (const hidden of ['blind@other.example', 'private.jpg', 'mixed_salt', 'unavailable'])
    expect(JSON.stringify(stored)).not.toContain(hidden)
  for (const update of [
    { hidden: true },
    { request: true },
    { body: null },
    { sealed: { core: 'ciphertext', wrap: null, snapshot: null } },
  ])
    expect(plainCopy({ ...thread, messages: [{ ...message, ...update }] }, 123)).toBeNull()
  for (const state of [{ folder: 'trash' }, { folder: 'requests' }, { left: true }])
    expect(plainCopy({ ...thread, ...state }, 123)).toBeNull()
  expect(() => checkedCopy(stored, 'wrong')).toThrow()
  expect(() =>
    checkedCopy({ ...stored, messages: [...stored.messages, ...stored.messages] }, cid)
  ).toThrow()
  expect(() => plainCopy({ ...thread, messages: [{ ...message, cid: 'wrong' }] }, 123)).toThrow()
})

test('device copies survive reopening but cannot cross accounts, origins, installations or devices', async () => {
  const owners = [
    device(),
    device({ origin: 'https://two.example' }),
    device({ username: 'alice' }),
    device({ instance: 'new' }),
    device({ device: 'other' }),
  ]
  try {
    for (const [i, owner] of owners.entries()) {
      const store = await openLetters(owner)
      try {
        expect(await store.list('')).toEqual([])
        await store.put(cid, plainCopy(thread, 10 + i))
      } finally {
        store.close()
      }
    }
    await eraseLetters(owners[0])
    for (const [i, owner] of owners.entries()) {
      const store = await openLetters(owner)
      try {
        expect((await store.get(cid))?.saved).toBe(i ? 10 + i : undefined)
        expect((await store.list('sunday')).length).toBe(i ? 1 : 0)
        await store.put(cid, null)
        await store.put(cid, plainCopy(thread, 222), true)
        expect(await store.get(cid)).toBeNull()
      } finally {
        store.close()
      }
    }
    await expect(
      openLetters({ ...owners[0], shared: true } as unknown as OfflineOwner)
    ).rejects.toThrow()
  } finally {
    for (const owner of owners) await eraseLetters(owner)
  }
})

test('cancellation closes pending offline reads and writes', async () => {
  const c = new AbortController()
  const owner = device({ signal: c.signal })
  const store = await openLetters(owner)
  try {
    const writing = store.put(cid, plainCopy(thread, 22), true)
    c.abort()
    await expect(writing).rejects.toThrow()
    await expect(store.get(cid)).rejects.toThrow()
    await expect(store.put(cid, plainCopy(thread, 23))).rejects.toThrow()
  } finally {
    store.close()
    await eraseLetters(owner)
  }
})

test('a stopped peer reads only its accepted mailbox after restart without opening delivery jobs', async () => {
  const hub = new Hub()
  const a = await makeNode(hub, 'Alice')
  const b = await makeNode(hub, 'Bob')
  let reader: P2pStore | null = null
  try {
    const now = 1700000000
    const signed = signMessage(
      a.node,
      { to: [], cc: [], bcc: [], subject: 'Journey', body: 'At noon' },
      [{ peer: b.node.ik, via: 'bcc' }],
      [],
      [],
      now
    )
    const owner = a.node.ik
    await land(a.store, {
      owner,
      path: [signed],
      source: null,
      accountBcc: ['private@other.example'],
      via: 'author',
      destinations: [],
      now,
      current: () => true,
    })
    a.node.stop()
    a.store.close()
    reader = await P2pStore.open(a.db)
    if (!reader) throw Error('Missing peer database')
    const read = (ik: string) => peerCopy(reader!, ik, signed.cid, new AbortController().signal)
    const held = await read(owner)
    expect(held?.messages[0].body).toBe('At noon')
    expect(JSON.stringify(held)).not.toContain('private@other.example')
    expect(JSON.stringify(held)).not.toContain(b.node.ik)
    expect(await read(b.node.ik)).toBeNull()
    const original = (await reader.db.get('letters_threads', [owner, signed.cid]))!
    await reader.db.put('letters_threads', { ...original, folder: 'requests' })
    expect(await read(owner)).toBeNull()
    await reader.db.put('letters_threads', original)
    await reader.db.delete('letters_box', [owner, signed.id])
    expect(await read(owner)).toBeNull()
  } finally {
    reader?.close()
    a.node.stop()
    b.node.stop()
    a.store.close()
    b.store.close()
    await removeP2pDb(a.db)
    await removeP2pDb(b.db)
  }
})
