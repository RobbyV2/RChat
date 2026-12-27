import { expect, test } from 'bun:test'
import { own } from './helpers/fixture'
import { waitUntil } from './helpers/test_clock'
import { Hub, makeNode, ManualClock, waitFor } from './p2p_net'
import { P2pStore, removeP2pDb } from '../p2p/db'
import { replacing, replaceDeviceKey } from '../p2p/device_rekey'
import { LOCAL } from '../p2p/limits'
import { PeerProfilePosts } from '../p2p/profile_posts/adapter'
import { parsePeerPostLink, peerPostUrl } from '../p2p/profile_posts/link'
import { PAGE_SIZE, POST_LENGTH } from '../p2p/profile_posts/model'
import { applyImport, dumpBytes, parseDump } from '../p2p/transfer'

function world() {
  const hub = new Hub()
  const clock = new ManualClock()
  async function peer(name: string, db?: string) {
    const p = await makeNode(hub, name, { db, clock })
    const posts = new PeerProfilePosts({ ...p, clock })
    const close = () => {
      posts.stop()
      p.node.stop()
      p.store.close()
    }
    own(p, async () => {
      close()
      await removeP2pDb(p.db)
    })
    return { ...p, posts, close, ik: p.node.ik }
  }
  return { peer, clock }
}

type Peer = Awaited<ReturnType<ReturnType<typeof world>['peer']>>
async function link(a: Peer, b: Peer) {
  for (const p of [a, b]) if (p.node.status !== 'online') await p.node.start()
  await a.node.addContact(await b.node.myCard())
  await waitFor(() => b.node.contact(a.ik)?.state === 'incoming', 'request', 2000)
  await b.node.accept(a.ik)
  await waitFor(
    () => !!a.node.readySessions(b.ik).length && !!b.node.readySessions(a.ik).length,
    'mutual contact',
    2000
  )
}

test('the author controls profile, direct and feed visibility over live sessions', async () => {
  const { peer, clock } = world()
  const a = await peer('Alice')
  const b = await peer('Bob')
  await link(a, b)
  const post = await a.posts.publish(a.ik, '  First post ', 'contacts')
  const other = await a.posts.publish(a.ik, 'Private', 'only_me')
  expect((await a.posts.list(a.ik, a.ik)).items).toEqual([other, post])
  expect((await b.posts.list(b.ik, a.ik)).items).toEqual([post])
  expect(await b.posts.get(b.ik, a.ik, other.id)).toBeNull()
  expect(await b.store.db.count('letters_objects')).toBe(0)
  expect((await b.posts.following(b.ik)).items).toEqual([])
  await b.posts.follow(b.ik, a.ik, true)
  expect((await b.posts.following(b.ik)).items).toEqual([post])
  expect(await a.posts.follows(a.ik)).toEqual([])
  await expect(b.posts.edit(b.ik, post.id, 'forged', 'contacts')).rejects.toThrow('available')
  await expect(b.posts.delete(a.ik, post.id)).rejects.toThrow('changed')
  const url = new URL(peerPostUrl('https://chat.example', post))
  expect(url.pathname + url.search).toBe('/p/')
  expect(parsePeerPostLink(url.pathname + url.hash)).toEqual({ author: a.ik, id: post.id })
  expect(parsePeerPostLink('/p/post/' + a.ik + '/' + post.id)).toBeNull()
  expect(parsePeerPostLink(url.pathname + url.hash + 'x')).toBeNull()
  clock.t += 500
  let rev = b.posts.revision()
  const edited = await a.posts.edit(a.ik, post.id, 'Update', 'contacts')
  await waitFor(() => b.posts.revision() > rev, 'edit notification', 2000)
  expect(peerPostUrl(url.origin, edited)).toBe(url.href)
  expect(edited).toMatchObject({ created: post.created, edited: clock.now(), body: 'Update' })
  expect(await b.posts.get(b.ik, a.ik, post.id)).toEqual(edited)
  await a.posts.edit(a.ik, post.id, 'Retracted', 'only_me')
  expect(await b.posts.get(b.ik, a.ik, post.id)).toBeNull()
  expect((await b.posts.following(b.ik)).items).toEqual([])
  rev = b.posts.revision()
  await a.posts.edit(a.ik, post.id, 'Back', 'contacts')
  await waitFor(() => b.posts.revision() > rev, 'publish notification', 2000)
  expect((await b.posts.list(b.ik, a.ik)).items[0]?.body).toBe('Back')
  rev = b.posts.revision()
  await a.posts.delete(a.ik, post.id)
  await waitFor(() => b.posts.revision() > rev, 'deletion notification', 2000)
  expect(await a.posts.get(a.ik, a.ik, post.id)).toBeNull()
  expect(await b.posts.get(b.ik, a.ik, post.id)).toBeNull()
  expect((await b.posts.following(b.ik)).items).toEqual([])
  await expect(a.posts.edit(a.ik, post.id, 'Restore', 'contacts')).rejects.toThrow('available')
  expect(JSON.stringify(await b.store.db.getAll('letters_objects'))).not.toContain('Update')
})

test('blocked, unrelated and replaced identities cannot read or mutate an old profile', async () => {
  const { peer } = world()
  const a = await peer('Alice')
  const b = await peer('Bob')
  await expect(a.posts.follow(a.ik, b.ik, true)).rejects.toThrow('contacts')
  await expect(a.posts.publish(a.ik, '  ', 'contacts')).rejects.toThrow()
  await expect(a.posts.publish(a.ik, 'x'.repeat(POST_LENGTH + 1), 'contacts')).rejects.toThrow()
  const post = await a.posts.publish(a.ik, 'Original', 'contacts')
  expect(await b.posts.get(b.ik, a.ik, post.id)).toBeNull()
  await link(a, b)
  await b.posts.follow(b.ik, a.ik, true)
  expect((await b.posts.following(b.ik)).items).toEqual([post])
  await a.node.block(b.ik)
  expect(await b.posts.get(b.ik, a.ik, post.id)).toBeNull()
  expect((await b.posts.following(b.ik)).items).toEqual([])
  await b.node.block(a.ik)
  expect(await b.posts.follows(b.ik)).toEqual([])
  await expect(b.posts.follow(b.ik, a.ik, true)).rejects.toThrow('contacts')
  await a.node.resetIdentity()
  expect(await a.posts.get(a.node.ik, a.node.ik, post.id)).toBeNull()
  await expect(a.posts.publish(a.ik, 'late edit', 'contacts')).rejects.toThrow('changed')
  const dump = await parseDump(await dumpBytes(a.store.db))
  expect(dump.stores.get('letters_objects') ?? []).toEqual([])
  expect(dump.skipped).toBe(0)
})

test('Following merges paged author reads newest first, unfollowing only removes that author', async () => {
  const { peer, clock } = world()
  const a = await peer('Alice')
  const b = await peer('Bob')
  const c = await peer('Chris')
  await link(a, b)
  await link(c, b)
  await Promise.all([a, c].map(p => b.posts.follow(b.ik, p.ik, true)))
  const ids: string[] = []
  for (let i = 0; i < PAGE_SIZE * 2 + 4; i++) {
    clock.t++
    const writer = i % 2 ? a : c
    ids.unshift((await writer.posts.publish(writer.ik, 'Post ' + i, 'contacts')).id)
  }
  const first = await b.posts.following(b.ik)
  expect(first.next).not.toBeNull()
  const middle = await b.posts.following(b.ik, first.next)
  expect(middle.next).not.toBeNull()
  const rest = await b.posts.following(b.ik, middle.next)
  expect(rest.next).toBeNull()
  expect(first.items.concat(middle.items, rest.items).map(p => p.id)).toEqual(ids)
  await b.posts.follow(b.ik, a.ik, false)
  const remaining = await b.posts.following(b.ik)
  expect(remaining.items.map(p => p.author)).toEqual(Array(PAGE_SIZE).fill(c.ik))
  expect((await b.posts.following(b.ik, remaining.next)).items).toHaveLength(2)
  expect(await b.posts.get(b.ik, a.ik, ids[0])).not.toBeNull()
})

test('Older posts does not pick up a new publication from an author absent from page one', async () => {
  const { peer, clock } = world()
  const a = await peer('Alice')
  const b = await peer('Bob')
  const c = await peer('Chris')
  await link(a, b)
  await link(c, b)
  for (const author of [a, c]) await b.posts.follow(b.ik, author.ik, true)
  const old = await c.posts.publish(c.ik, 'Old news', 'contacts')
  for (let i = 0; i < PAGE_SIZE; i++) {
    clock.t++
    await a.posts.publish(a.ik, 'Update ' + i, 'contacts')
  }
  const first = await b.posts.following(b.ik)
  expect(first.items.map(p => p.author)).toEqual(Array(PAGE_SIZE).fill(a.ik))
  expect(first.next).not.toBeNull()
  const revision = b.posts.revision()
  ++clock.t
  const newest = await c.posts.publish(c.ik, 'New today', 'contacts')
  await waitFor(() => b.posts.revision() > revision, 'feed refresh', 2000)
  const second = await b.posts.following(b.ik, first.next)
  expect(second.items).toEqual([old])
  expect(second.next).toBeNull()
  expect((await b.posts.following(b.ik)).items[0]).toEqual(newest)
})

test('posts survive rekey and a move, remain outside mailboxes and stay deleted on stale merge', async () => {
  const { peer, clock } = world()
  const a = await peer('Alice')
  const b = await peer('Bob')
  await link(a, b)
  await a.store.sealing.setAll(true)
  const post = await a.posts.publish(a.ik, 'Personal notes', 'only_me')
  await a.posts.follow(a.ik, b.ik, true)
  const raw = (await a.store.sealing.stored.getAll('letters_objects')) as { wire: Uint8Array }[]
  expect(raw).toHaveLength(2)
  expect(raw.every(r => r.wire instanceof Uint8Array)).toBe(true)
  expect(await a.store.db.count('letters_box')).toBe(0)
  expect(await a.store.db.count('letters_outbox')).toBe(0)
  expect(await replaceDeviceKey(a.store, LOCAL.search)).toBe(true)
  await waitUntil(async () => !(await replacing(a.store)), 'device key rotated', 3000)
  const dump = await parseDump(await dumpBytes(a.store.db, clock.now()))
  expect(dump.skipped).toBe(0)
  const target = await P2pStore.create('profile-test-' + Math.random())
  try {
    await applyImport(target.db, dump, 'new', { now: clock.now() })
  } finally {
    target.close()
  }
  const moved = await peer('Moved', target.name)
  expect(moved.ik).toBe(a.ik)
  expect(await moved.posts.get(moved.ik, moved.ik, post.id)).toEqual(post)
  expect(await moved.posts.follows(moved.ik)).toEqual([b.ik])
  const revised = await a.posts.edit(a.ik, post.id, 'Revised', 'only_me')
  await a.posts.follow(a.ik, b.ik, false)
  const updated = await parseDump(await dumpBytes(a.store.db, clock.now()))
  await applyImport(moved.store.db, updated, 'merge', { now: clock.now() })
  expect(await moved.posts.get(moved.ik, moved.ik, post.id)).toEqual(revised)
  expect(await moved.posts.follows(moved.ik)).toEqual([])
  await a.posts.delete(a.ik, post.id)
  const removed = await parseDump(await dumpBytes(a.store.db, clock.now()))
  await applyImport(moved.store.db, removed, 'merge', { now: clock.now() })
  expect(await moved.posts.get(moved.ik, moved.ik, post.id)).toBeNull()
  await applyImport(a.store.db, dump, 'merge', { now: clock.now() })
  expect(await a.posts.get(a.ik, a.ik, post.id)).toBeNull()
  expect(await a.posts.follows(a.ik)).toEqual([])
})

test('an author changing the audience while another feed request is pending hides the old result', async () => {
  const { peer } = world()
  const a = await peer('Alice')
  const b = await peer('Bob')
  const c = await peer('Chris')
  await link(a, b)
  await link(c, b)
  await b.posts.follow(b.ik, a.ik, true)
  await b.posts.follow(b.ik, c.ik, true)
  const post = await a.posts.publish(a.ik, 'Short-lived', 'contacts')
  const delayed = c.node.readySessions(b.ik)[0]
  const arrived = Promise.withResolvers<void>()
  const release = Promise.withResolvers<void>()
  delayed.on('posts_read', async ({ request }) => {
    arrived.resolve()
    await release.promise
    await delayed.send({ t: 'posts_page', request, items: [], next: null })
  })
  const direct = a.node.readySessions(b.ik)[0]
  const sent = Promise.withResolvers<void>()
  const send = direct.send.bind(direct)
  direct.send = async m => {
    await send(m)
    if (m.t === 'posts_page') sent.resolve()
  }
  const pending = b.posts.following(b.ik)
  await Promise.all([arrived.promise, sent.promise])
  const old = b.posts.revision()
  await a.posts.edit(a.ik, post.id, 'Private', 'only_me')
  await waitFor(() => b.posts.revision() > old, 'privacy notification', 2000)
  release.resolve()
  expect((await pending).items).toEqual([])
  expect((await b.posts.following(b.ik)).items).toEqual([])
})

test('a session cannot return a different author or a private post, and old clients time out', async () => {
  const { peer, clock } = world()
  const a = await peer('Alice')
  const b = await peer('Bob')
  await link(a, b)
  const post = await a.posts.publish(a.ik, 'Hello', 'contacts')
  const session = a.node.readySessions(b.ik)[0]
  for (const spoof of [{ author: b.ik }, { audience: 'only_me' }]) {
    session.on('posts_read', ({ request }) =>
      session.send({ t: 'posts_page', request, items: [{ ...post, ...spoof }], next: null })
    )
    expect(await b.posts.get(b.ik, a.ik, post.id)).toBeNull()
  }
  expect(b.node.readySessions(a.ik)[0].struck?.what).toBe('posts_page')
  session.on('posts_read', () => {})
  const pending = b.posts.get(b.ik, a.ik, post.id)
  await clock.advance(5001)
  expect(await pending).toBeNull()
  const held = b.posts.list(b.ik, a.ik)
  b.posts.stop()
  await expect(held).rejects.toThrow('changed')
})
