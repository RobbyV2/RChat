import { expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { built } from './helpers/perms'
import { own } from './helpers/fixture'
import { Hub, makeNode, ManualClock, waitFor } from './p2p_net'
import { PICTURE_MODULE, type PictureModule } from '../picture_files'
import { b64u } from '../p2p/canonical'
import { P2pStore, removeP2pDb } from '../p2p/db'
import { PeerProfilePosts } from '../p2p/profile_posts/adapter'
import { LOCAL } from '../p2p/limits'
import { checkedImage, imageFor, readImage } from '../p2p/profile_posts/image'
import { prepareImage, previewBlob } from '../p2p/profile_posts/image_files'
import { makePost } from '../p2p/profile_posts/model'
import { applyImport, CHANGED, dumpBytes, parseDump } from '../p2p/transfer'

const picture = async (): Promise<PictureModule> => {
  const mod = (await import(built(`${PICTURE_MODULE}.js`))) as PictureModule & {
    initSync: (init: { module: Uint8Array }) => unknown
  }
  mod.initSync({ module: readFileSync(built(`${PICTURE_MODULE}_bg.wasm`)) })
  return mod
}
let pictureReady: Promise<PictureModule> | undefined
const loadPicture = () => (pictureReady ??= picture())
const fixture = (name: string) =>
  new Uint8Array(
    readFileSync(new URL('../../../../../assets/strip_cases/' + name, import.meta.url))
  )
const png = () => new Blob([fixture('text.png')], { type: 'image/png' })
const jpeg = () => new Blob([fixture('upright.jpg')], { type: 'image/jpeg' })

test('only a bounded, decoded, detail-free static image can become a profile post thumbnail', async () => {
  for (const file of [png(), jpeg()]) {
    const thumb = await prepareImage(file, { loadPicture })
    expect(thumb).toMatchObject({ width: 24, height: 16, type: file.type })
    expect(thumb.bytes.length).toBeLessThan(file.size)
    const text = new TextDecoder().decode(thumb.bytes)
    for (const detail of ['SecretCam', 'Owner Name', 'harbour office'])
      expect(text).not.toContain(detail)
    const post = makePost('author', 'photo', 'contacts', 10)
    const image = imageFor(post, thumb)
    const attached = { ...post, image }
    expect(readImage({ ...image, size: 6145 })).toBeNull()
    expect(readImage({ ...image, width: 161 })).toBeNull()
    expect(checkedImage(attached, 'https://example.invalid/photo')).toBeNull()
    const data = b64u(thumb.bytes)
    expect(checkedImage({ ...attached, edited: 11 }, data)).toBeNull()
    expect(checkedImage({ ...attached, author: 'another' }, data)).toBeNull()
    expect((await previewBlob(attached, data, { loadPicture }))?.size).toBe(image.size)
    thumb.bytes[thumb.bytes.length >> 1] ^= 1
    expect(checkedImage(attached, b64u(thumb.bytes))).toBeNull()
  }
})

test('animation, forged MIME, excessive pixels and large files fail before decoding', async () => {
  const huge = fixture('text.png')
  new DataView(huge.buffer).setUint32(16, 50_000_000)
  const oversized = Object.defineProperty(png(), 'size', { value: 25 * 1024 * 1024 + 1 })
  for (const file of [
    oversized,
    new Blob([huge], { type: 'image/png' }),
    new Blob([fixture('frames.png')], { type: 'image/png' }),
    new Blob([fixture('frames.gif')], { type: 'image/gif' }),
    new Blob([fixture('upright.jpg')], { type: 'image/png' }),
    new Blob(['<svg/>'], { type: 'image/jpeg' }),
  ]) {
    await expect(prepareImage(file, { loadPicture })).rejects.toThrow('JPEG')
  }
})

function world() {
  const hub = new Hub()
  const clock = new ManualClock()
  async function peer(name: string, db?: string, files = LOCAL.files) {
    const p = await makeNode(hub, name, { db, clock })
    const policy = { current: true, enabled: true, decode: loadPicture }
    const posts = new PeerProfilePosts({
      ...p,
      clock,
      files,
      follow: LOCAL.follow,
      current: () => policy.current,
      enabled: () => policy.enabled,
      loadPicture: () => policy.decode(),
    })
    own(p, async () => {
      posts.stop()
      p.node.stop()
      p.store.close()
      if (!db) await removeP2pDb(p.db)
    })
    return { ...p, policy, posts, ik: p.node.ik }
  }
  return { peer, clock }
}

type Peer = Awaited<ReturnType<ReturnType<typeof world>['peer']>>

async function connect(a: Peer, b: Peer) {
  await a.node.start()
  await b.node.start()
  await a.node.addContact(await b.node.myCard())
  await waitFor(() => b.node.contact(a.ik)?.state === 'incoming', 'request', 2000)
  await b.node.accept(a.ik)
  await waitFor(
    () => !!a.node.readySessions(b.ik).length && !!b.node.readySessions(a.ik).length,
    'mutual contact',
    2000
  )
}

const encrypted = async (p: Peer) => {
  const rows = (await p.store.sealing.stored.getAll('letters_objects')) as { wire: unknown }[]
  expect(rows).toHaveLength(1)
  expect(rows[0].wire instanceof Uint8Array).toBe(true)
  expect(await p.store.db.count('blobs')).toBe(0)
  expect(await p.store.db.count('blob_parts')).toBe(0)
}

test('identity limits suppress oversized thumbnail requests while preserving post text and stored copies', async () => {
  const { peer } = world()
  const a = await peer('Alice')
  const b = await peer('Bob', undefined, { ...LOCAL.files, side: 20 })
  await connect(a, b)
  const post = await a.posts.publish(a.ik, 'Photo', 'contacts', png())
  const text = (await b.posts.list(b.ik, a.ik)).items[0]
  expect(text.body).toBe('Photo')
  expect(text.image).toBeUndefined()
  let requested = false
  const s = b.node.readySessions(a.ik)[0]
  const send = s.send.bind(s)
  s.send = async m => {
    if (m.t === 'posts_read' && m.image) requested = true
    return send(m)
  }
  expect(await b.posts.preview(b.ik, post)).toBeNull()
  expect(requested).toBe(false)
  expect((await a.posts.preview(a.ik, post))?.type).toBe('image/png')
  await expect(
    prepareImage(png(), { files: { ...LOCAL.files, previewPixels: 100 }, loadPicture })
  ).rejects.toThrow('JPEG')
})

test('only a direct preview request returns image bytes, never the feed, a link or a different post', async () => {
  const { peer } = world()
  const a = await peer('Alice')
  const b = await peer('Bob')
  const post = await a.posts.publish(a.ik, 'Photo', 'contacts', png())
  await encrypted(a)
  expect(post.image).toMatchObject({ width: 24, height: 16, type: 'image/png' })
  expect((await a.posts.preview(a.ik, post))?.size).toBe(post.image!.size)
  expect(await b.posts.preview(b.ik, post)).toBeNull()
  await connect(a, b)
  const s = a.node.readySessions(b.ik)[0]
  const frames: string[] = []
  const send = s.send.bind(s)
  s.send = async message => {
    if (message.t === 'posts_page') frames.push(JSON.stringify(message))
    return send(message)
  }
  await b.posts.follow(b.ik, a.ik, true)
  expect((await b.posts.list(b.ik, a.ik)).items).toEqual([post])
  expect((await b.posts.following(b.ik)).items).toEqual([post])
  expect(await b.posts.get(b.ik, a.ik, post.id)).toEqual(post)
  expect(frames).toHaveLength(3)
  expect(frames.join('')).not.toContain('thumbnail')
  const image = await b.posts.preview(b.ik, post)
  expect(image?.type).toBe('image/png')
  expect(image?.size).toBe(post.image!.size)
  expect(frames.at(-1)).toContain('thumbnail')
  expect(await b.store.db.count('blobs')).toBe(0)
  const copy = JSON.stringify(await b.store.db.getAll('letters_objects'))
  expect(copy).not.toContain(post.image!.id)
  expect(copy).not.toContain('thumbnail')
  const privatePost = await a.posts.publish(a.ik, 'Just me', 'only_me', png())
  expect(await b.posts.preview(b.ik, privatePost)).toBeNull()
  expect(await b.posts.preview(b.ik, { ...post, image: privatePost.image })).toBeNull()
  expect(await b.posts.preview(b.ik, { ...post, id: privatePost.id })).toBeNull()
  expect((await a.posts.preview(a.ik, privatePost))?.size).toBe(post.image!.size)
  expect(frames.slice(4).join('')).not.toContain('thumbnail')
})

test('edits invalidate old thumbnails, including text-only changes, replacement, removal and deletion', async () => {
  const { peer } = world()
  const a = await peer('Alice')
  const b = await peer('Bob')
  await connect(a, b)
  const post = await a.posts.publish(a.ik, 'Photo', 'contacts', png())
  expect(await b.posts.preview(b.ik, post)).not.toBeNull()
  const edited = await a.posts.edit(a.ik, post.id, 'Updated', 'contacts')
  expect(edited.image?.id).not.toBe(post.image?.id)
  expect(await b.posts.preview(b.ik, post)).toBeNull()
  expect((await b.posts.preview(b.ik, edited))?.type).toBe('image/png')
  const replaced = await a.posts.edit(a.ik, post.id, 'Updated', 'contacts', jpeg())
  expect(await b.posts.preview(b.ik, edited)).toBeNull()
  expect((await b.posts.preview(b.ik, replaced))?.type).toBe('image/jpeg')
  const removed = await a.posts.edit(a.ik, post.id, 'Updated', 'contacts', null)
  expect(removed.image).toBeUndefined()
  expect(await b.posts.preview(b.ik, replaced)).toBeNull()
  expect(JSON.stringify(await a.store.db.getAll('letters_objects'))).not.toContain('thumbnail')
  const hidden = await a.posts.edit(a.ik, post.id, 'Private', 'only_me', png())
  expect(await b.posts.preview(b.ik, hidden)).toBeNull()
  const shared = await a.posts.edit(a.ik, post.id, 'Shared', 'contacts')
  await a.posts.delete(a.ik, post.id)
  expect(await b.posts.preview(b.ik, shared)).toBeNull()
  expect(await a.posts.preview(a.ik, shared)).toBeNull()
  expect(JSON.stringify(await a.store.db.getAll('letters_objects'))).not.toContain('thumbnail')
})

test('text-only policy, contact loss and identity reset revoke previews', async () => {
  const { peer } = world()
  const a = await peer('Alice')
  const b = await peer('Bob')
  await connect(a, b)
  const post = await a.posts.publish(a.ik, 'Photo', 'contacts', png())
  expect(await b.posts.preview(b.ik, post)).not.toBeNull()
  a.policy.enabled = false
  a.posts.imagesChanged()
  await expect(a.posts.publish(a.ik, 'No', 'contacts', jpeg())).rejects.toThrow('turned off')
  expect((await b.posts.get(b.ik, a.ik, post.id))?.image).toBeUndefined()
  expect(await b.posts.preview(b.ik, post)).toBeNull()
  expect((await a.posts.publish(a.ik, 'Text', 'contacts')).image).toBeUndefined()
  a.policy.enabled = true
  b.policy.enabled = false
  expect(await b.posts.preview(b.ik, post)).toBeNull()
  b.policy.enabled = true
  await a.node.block(b.ik)
  expect(await b.posts.preview(b.ik, post)).toBeNull()
  await a.node.resetIdentity()
  expect(await a.posts.preview(a.ik, post)).toBeNull()
  expect(await a.posts.preview(a.node.ik, post)).toBeNull()
  const dump = await parseDump(await dumpBytes(a.store.db))
  expect(dump.stores.get('letters_objects') ?? []).toEqual([])
})

test('a late decode cannot outlive a privacy change, abort, logout or session', async () => {
  const { peer } = world()
  const a = await peer('Alice')
  const b = await peer('Bob')
  await connect(a, b)
  let post = await a.posts.publish(a.ik, 'Photo', 'contacts', png())
  const gate = async (close: (abort: AbortController) => Promise<void>) => {
    const started = Promise.withResolvers<void>()
    const finish = Promise.withResolvers<void>()
    b.policy.decode = async () => {
      started.resolve()
      await finish.promise
      return loadPicture()
    }
    const abort = new AbortController()
    const pending = b.posts.preview(b.ik, post, abort.signal)
    await started.promise
    await close(abort)
    finish.resolve()
    expect(await pending).toBeNull()
  }
  await gate(async abort => abort.abort())
  await gate(async () => {
    b.policy.current = false
  })
  b.policy.current = true
  await gate(async () => {
    const rev = b.posts.revision()
    await a.posts.edit(a.ik, post.id, 'Hidden', 'only_me')
    await waitFor(() => b.posts.revision() > rev, 'revoked', 2000)
  })
  expect(await b.posts.preview(b.ik, post)).toBeNull()
  const before = b.posts.revision()
  post = await a.posts.edit(a.ik, post.id, 'Shared again', 'contacts')
  await waitFor(() => b.posts.revision() > before, 'shared', 2000)
  await gate(async () => b.node.remove(a.ik))
})

// Each destination owns its policy and vault, even if another test has stubbed
// Math.random. Register cleanup before the first assertion or import.
async function destination(required: boolean) {
  const target = own(await P2pStore.create('image-move-' + crypto.randomUUID()), async store => {
    if (!store.closed) store.close()
    await removeP2pDb(store.name)
  })
  await target.sealing.setAll(required)
  return target
}

const destinationState = async (store: P2pStore) => ({
  required: store.sealing.everything,
  sealedAny: store.sealing.sealedAny,
  rooms: store.sealing.sealedRooms(),
  keys: await store.db.getAllKeys('meta'),
  metadata: await store.db.getAll('meta'),
  identity: await store.self(),
  objects: await store.db.count('letters_objects'),
})

test('a wrong destination cannot provision a key or change existing sealing settings', async () => {
  const { peer, clock } = world()
  const a = await peer('Alice')
  await a.posts.publish(a.ik, 'Private', 'only_me', png())
  const dump = await parseDump(await dumpBytes(a.store.db, clock.now()))
  for (const required of [false, true]) {
    const target = await destination(required)
    const before = await destinationState(target)
    expect(before.sealedAny).toBe(required)
    await expect(
      applyImport(target.db, dump, 'new', { destinationKey: 'not-here' })
    ).rejects.toThrow(CHANGED)
    expect(await destinationState(target)).toEqual(before)
  }
})

test('a new device seals the imported image even when the site does not require sealed storage', async () => {
  const { peer, clock } = world()
  const a = await peer('Alice')
  const post = await a.posts.publish(a.ik, 'Private', 'only_me', png())
  const dump = await parseDump(await dumpBytes(a.store.db, clock.now()))
  expect(dump.skipped).toBe(0)
  const target = await destination(false)
  expect(target.sealing.sealedAny).toBe(false)
  await applyImport(target.db, dump, 'new', { now: clock.now() })
  target.close()
  const moved = await peer('Moved', target.name)
  expect(moved.ik).toBe(a.ik)
  await encrypted(moved)
  expect((await moved.posts.preview(moved.ik, post))?.size).toBe(post.image!.size)
})

test('an unavailable device key fails closed and never creates a plaintext image', async () => {
  const a = await world().peer('Alice')
  a.store.sealing.setRoom = async () => {}
  await expect(a.posts.publish(a.ik, 'Image', 'contacts', png())).rejects.toThrow('encrypted')
  expect(await a.store.db.count('letters_objects')).toBe(0)
  expect(await a.store.db.count('blobs')).toBe(0)
  const plain = await a.posts.publish(a.ik, 'Only text', 'contacts')
  expect(plain.image).toBeUndefined()
})

test('aborting a pending image cancels that request without waiting for an older peer', async () => {
  const { peer } = world()
  const a = await peer('Alice')
  const b = await peer('Bob')
  await connect(a, b)
  const post = await a.posts.publish(a.ik, 'Photo', 'contacts', png())
  const got = Promise.withResolvers<void>()
  a.node.readySessions(b.ik)[0].on('posts_read', () => got.resolve())
  const abort = new AbortController()
  const request = b.posts.preview(b.ik, post, abort.signal)
  await got.promise
  abort.abort()
  expect(await request).toBeNull()
})
