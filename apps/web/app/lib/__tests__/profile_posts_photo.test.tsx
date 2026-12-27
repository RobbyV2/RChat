import { expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { renderToStaticMarkup } from 'react-dom/server'
import { PostCard, PostEditor } from '../../components/profile_posts/post'
import { ops } from '../api/gen'
import { AccountProvider } from '../client/react'
import { P2pProvider } from '../client/p2p_react'
import { blank } from '../p2p/contacts'
import { removeP2pDb } from '../p2p/db'
import { keyId, newKeyPair } from '../p2p/keys'
import { PeerProfilePosts, type PeerPost } from '../p2p/profile_posts/adapter'
import { hostedPosts } from '../profile_posts/hosted'
import type { Post } from '../profile_posts/model'
import { photoLimit, photoProblem, HOSTED_MAX, MIB } from '../profile_posts/photo'
import { peerPosts } from '../profile_posts/peer'
import { imageSize } from '../sniff'
import { media, user } from './fixtures'
import { answerOp } from './helpers/api_stub'
import { testClock } from './helpers/test_clock'
import { createPeerFixture } from './peer_fixture'
import { Hub, makeNode } from './p2p_net'
import { testAccount } from './test_account'

const sample = (name: string) =>
  new Uint8Array(
    readFileSync(new URL('../../../../../assets/strip_cases/' + name, import.meta.url))
  )
const png = sample('text.png')
const size = imageSize(png)!
const photo = new File([png], 'private site.png', { type: 'image/png' })
const revision = '3435f856840efa87129ab063054f1770'
const image = {
  revision,
  mime: photo.type,
  width: size.w,
  height: size.h,
  expires_at: 2_000_000_000,
}
const post: Post = {
  id: '73',
  author: 'bob',
  user: user('bob'),
  body: 'A little hello',
  audience: 'profile',
  created: 1000,
  edited: null,
  image,
}
const signal = new AbortController().signal

test('photo controls keep text visible and never expose an address or bytes in initial markup', () => {
  const account = testAccount('alice')
  const source = hostedPosts(account, null)
  const card = (item = post) =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <PostCard source={source} post={item} open={() => {}} edit={() => {}} />
      </AccountProvider>
    )
  const html = card()
  expect(html).toContain('Show photo')
  expect(html).toContain('Photo expires')
  expect(html).not.toContain(revision)
  expect(html).not.toContain('<img')
  expect(html).not.toContain('/media')
  expect(card({ ...post, audience: 'private' })).not.toContain('Show photo')
  expect(card({ ...post, image: { ...image, expires_at: 1 } })).not.toContain('Show photo')
  Object.assign(account.store.getInitialState(), { streamer: true })
  expect(card()).not.toContain('Show photo')
  expect(card()).toContain(post.body)
  Object.assign(account.store.getInitialState(), { streamer: false, blocked: { bob: true } })
  expect(card()).not.toContain('Show photo')
})

test('hosted writes strip camera details, send only the upload handle and distinguish retaining from removing', async () => {
  const account = testAccount('bob')
  const source = hostedPosts(account, null)
  const uploads: string[] = []
  answerOp(account.api, ops.upload_media, async args => {
    const file = args.body.get('file')
    if (!(file instanceof File)) throw new Error('No file')
    uploads.push(file.name)
    expect(file.type).toBe('image/png')
    expect(file.size).toBeLessThan(png.length)
    expect(await file.text()).not.toContain('SecretCam')
    expect(args.query?.place).toBeNull()
    expect(args.query?.details).toBeUndefined()
    return media({ id: 'private-upload' })
  })
  const sent: unknown[] = []
  const answer = {
    author: user('bob'),
    created_at: 1,
    edited_at: null,
    body: 'Post',
    id: 73,
    audience: 'private' as const,
    image,
  }
  answerOp(account.api, ops.profile_posts_create, args => {
    sent.push(args.body)
    return answer
  })
  answerOp(account.api, ops.profile_posts_edit, args => {
    sent.push(args.body)
    return answer
  })
  await source.save('New', 'private', undefined, photo)
  await source.save('Keep', 'profile', post)
  await source.save('Replace', 'profile', post, photo)
  await source.save('Remove', 'public', post, null)
  expect(uploads).toEqual(['photo.png', 'photo.png'])
  expect(sent).toEqual([
    { body: 'New', audience: 'private', image_upload: 'private-upload' },
    { body: 'Keep', audience: 'profile' },
    { body: 'Replace', audience: 'profile', image_upload: 'private-upload' },
    { body: 'Remove', audience: 'public', remove_image: true },
  ])
})

test('invalid, disguised, oversized, animated and disabled uploads fail before transport', async () => {
  const account = testAccount('alice')
  const source = hostedPosts(account, null)
  let uploads = 0
  answerOp(account.api, ops.upload_media, () => {
    uploads++
    return media()
  })
  const send = (file: File) => source.save('Post', 'public', undefined, file)
  await expect(send(new File(['<svg/>'], 'image.png', { type: 'image/png' }))).rejects.toThrow()
  await expect(
    send(new File([sample('frames.png')], 'image.png', { type: 'image/png' }))
  ).rejects.toThrow()
  await expect(
    send(new File([sample('frames.webp')], 'image.webp', { type: 'image/webp' }))
  ).rejects.toThrow()
  await expect(send(new File([png], 'photo.jpg', { type: 'image/jpeg' }))).rejects.toThrow()
  const large = Object.defineProperty(new File([png], 'huge.png', { type: 'image/png' }), 'size', {
    value: HOSTED_MAX + 1,
  })
  await expect(send(large)).rejects.toThrow()
  await expect(source.save('', 'public', undefined, photo)).rejects.toThrow()
  account.store.setState(s => ({ settings: { ...s.settings, asset_uploads: false } }))
  await expect(send(photo)).rejects.toThrow()
  expect(uploads).toBe(0)
  expect(photoLimit(account.store.getState(), 'hosted')).toBe(0)
  expect(
    photoProblem(new File([png], 'x.webp', { type: 'image/webp' }), 'peer', 25 * MIB)
  ).not.toBeNull()
})

test('a permission change or logout during upload cannot attach the resulting file', async () => {
  const account = testAccount('alice')
  const source = hostedPosts(account, null)
  let saved = false
  answerOp(account.api, ops.profile_posts_create, () => {
    saved = true
    throw new Error('Unexpected publish')
  })
  answerOp(account.api, ops.upload_media, () => {
    account.store.setState(s => ({ settings: { ...s.settings, asset_uploads: false } }))
    return media()
  })
  await expect(source.save('One', 'profile', undefined, photo)).rejects.toThrow('unavailable')
  account.store.setState(s => ({ settings: { ...s.settings, asset_uploads: true } }))
  answerOp(account.api, ops.upload_media, () => {
    account.lifetime.endSession()
    return media()
  })
  await expect(source.save('Two', 'profile', undefined, photo)).rejects.toThrow('changed')
  expect(saved).toBe(false)
})

test('hosted reads belong to the author, post and revision and discard late or invalid images', async () => {
  const clock = testClock(1_700_000_000_000)
  const account = testAccount('alice')
  const pending = Promise.withResolvers<Blob>()
  const reads: string[] = []
  let next: Blob | Promise<Blob> = photo
  account.api.authedBlob = async (url, server, stop, limit) => {
    expect(server).toBe('club')
    expect(stop?.aborted).toBe(false)
    expect(limit).toBe(HOSTED_MAX)
    reads.push(url)
    return next
  }
  const source = hostedPosts(account, 'club')
  const read = () => source.preview(post, signal)
  expect(await read()).toBe(photo)
  expect(reads[0]).toBe(
    account.api.base + '/users/bob/posts/73/media?revision=' + revision + '&server=club'
  )
  for (next of [
    new Blob(['<svg/>'], { type: photo.type }),
    new Blob([png], { type: 'image/jpeg' }),
    new Blob([sample('frames.png')], { type: photo.type }),
  ])
    expect(await read()).toBeNull()
  next = pending.promise
  const late = read()
  account.store.setState({ blocked: { bob: true } })
  pending.resolve(photo)
  expect(await late).toBeNull()
  const count = reads.length
  expect(await read()).toBeNull()
  account.store.setState({ blocked: {}, streamer: true })
  expect(await read()).toBeNull()
  account.store.setState({ streamer: false })
  clock.set(image.expires_at * 1000)
  expect(await read()).toBeNull()
  expect(reads).toHaveLength(count)
})

test('anonymous reads only display public photos, with no fallback after refusal', async () => {
  const account = testAccount('alice')
  account.store.setState({ me: null, guest: false })
  let attempts = 0
  account.api.authedBlob = async () => {
    attempts++
    throw new Error('Denied')
  }
  const source = hostedPosts(account, null)
  const read = (item: Post) => source.preview(item, signal)
  expect(await read(post)).toBeNull()
  expect(await read({ ...post, audience: 'private' })).toBeNull()
  await expect(read({ ...post, audience: 'public' })).rejects.toThrow('Denied')
  expect(attempts).toBe(1)
})

test('peer attachments honor the live adapter, mutual contacts, audience and writer identity', async () => {
  const account = testAccount('hosted')
  const app = createPeerFixture(account, 'hosted')
  const p = await makeNode(new Hub(), 'Travel')
  let allowed = true
  const peer = new PeerProfilePosts({ ...p, enabled: () => allowed })
  const viewer = p.node.ik
  const friend = { ...blank(keyId(newKeyPair().pk), 1), state: 'mutual' as const }
  app.p2p.profilePosts = () => peer
  app.useP2p.setState({ me: viewer, name: 'Travel', enabled: true, contacts: [friend] })
  Object.assign(app.useP2p.getInitialState(), app.useP2p.getState())
  const source = peerPosts(app, peer, viewer)
  const item: PeerPost = {
    id: 'p',
    author: friend.ik,
    audience: 'contacts',
    created: 1,
    edited: null,
    body: 'Hello',
    image: { id: 'thumb', type: 'image/png', width: size.w, height: size.h, size: photo.size },
  }
  const editor = () =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <P2pProvider identity={app}>
          <PostEditor source={source} cancel={() => {}} saved={() => {}} />
        </P2pProvider>
      </AccountProvider>
    )
  const reads: string[] = []
  const writes: (Blob | null | undefined)[] = []
  const mine = { ...item, author: viewer }
  peer.publish = async (owner, _body, _audience, attachment) => {
    expect(owner).toBe(viewer)
    writes.push(attachment)
    return mine
  }
  peer.edit = async (owner, id, _body, _audience, attachment) => {
    expect(owner).toBe(viewer)
    expect(id).toBe(mine.id)
    writes.push(attachment)
    return mine
  }
  peer.preview = async (owner, target) => {
    reads.push(owner + ':' + target.author)
    return photo
  }
  try {
    expect(editor()).toContain('160 pixels')
    expect(editor()).toContain('6 KiB')
    expect(editor()).not.toContain('image/webp')
    await source.save('New', 'contacts', undefined, photo)
    await source.save('Keep', 'only_me', mine)
    await source.save('Remove', 'only_me', mine, null)
    expect(writes[0]).toBe(photo)
    expect(writes[1]).toBeUndefined()
    expect(writes[2]).toBeNull()
    expect(await source.preview(item, signal)).toBe(photo)
    expect(await source.preview({ ...item, audience: 'only_me' }, signal)).toBeNull()
    allowed = false
    expect(editor()).not.toContain('Add photo')
    await expect(source.save('post', 'contacts', undefined, photo)).rejects.toThrow('turned off')
    expect(writes).toHaveLength(3)
    expect(await source.preview(item, signal)).toBeNull()
    allowed = true
    app.useP2p.setState({ contacts: [{ ...friend, state: 'blocked' }] })
    expect(await source.preview(item, signal)).toBeNull()
    app.useP2p.setState({ me: null })
    await expect(source.preview(item, signal)).rejects.toThrow('changed')
    expect(reads).toEqual([viewer + ':' + friend.ik])
  } finally {
    peer.stop()
    p.node.stop()
    p.store.close()
    await removeP2pDb(p.db)
  }
})
