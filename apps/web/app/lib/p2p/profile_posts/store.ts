import type { Page } from '../../load'
import { b64u } from '../canonical'
import type { P2pStore } from '../db'
import { keyId } from '../keys'
import { isContact, type PeerObject } from '../letters/store'
import { storedSealed } from '../sealed_db'
import { checkedImage, imageFor, type Thumbnail } from './image'
import { isPostId, makePost, PAGE_SIZE, type Audience, type PeerPost } from './model'
import { FOLLOWS, POSTS, profileWire, room, TABLE } from './records'

function postOf(row: PeerObject | undefined, owner: string, own: boolean) {
  const wire = profileWire(row, owner)
  if (!wire || !('post' in wire)) return null
  return own || wire.post.audience === 'contacts' ? wire.post : null
}

export interface Query {
  id: string | null
  before: string | null
  image?: string
}

export type PostPage = Page<PeerPost> & { thumbnail?: string }

const postRange = (owner: string, before: string | null = null) =>
  IDBKeyRange.bound([owner, POSTS], [owner, POSTS + (before ?? '\uffff')], true, true)

export async function readPage(
  store: P2pStore,
  owner: string,
  reader: string,
  query: Query
): Promise<PostPage> {
  const own = reader === owner
  const tx = store.db.transaction([TABLE, 'self', 'contacts'])
  const self = await tx.objectStore('self').get('me')
  const empty = { items: [], next: null }
  if (
    !self ||
    keyId(self.ik.pk) !== owner ||
    self.moved ||
    (!own && !isContact(await tx.objectStore('contacts').get(reader)))
  )
    return empty
  const objects = tx.objectStore(TABLE)
  if (query.id !== null) {
    const row = await objects.get([owner, POSTS + query.id])
    const post = postOf(row, owner, own)
    if (!post) return empty
    if (query.image === undefined) return { items: [post], next: null }
    // Only this exact, still visible post can authorize a thumbnail read.
    if (!row || !storedSealed(row) || post.image?.id !== query.image || !('thumbnail' in row.wire))
      return empty
    return { items: [post], next: null, thumbnail: row.wire.thumbnail }
  }
  const items: PeerPost[] = []
  for (
    let c = await objects.openCursor(postRange(owner, query.before), 'prev');
    c;
    c = await c.continue()
  ) {
    const item = postOf(c.value, owner, own)
    if (!item) continue
    if (items.length === PAGE_SIZE) return { items, next: items.at(-1)!.id }
    items.push(item)
  }
  return { items, next: null }
}

function followsOf(row: PeerObject | undefined, owner: string) {
  if (!row) return { following: [], updated: 0 }
  const wire = profileWire(row, owner)
  if (!wire || !('following' in wire))
    throw new Error('Could not read who you follow on this device.')
  return wire
}

export async function follows(store: P2pStore, owner: string) {
  return followsOf(await store.db.get(TABLE, [owner, FOLLOWS]), owner).following
}

type Change =
  | { op: 'follow'; peer: string; on: boolean }
  | { op: 'publish'; body: string; audience: Audience; image?: Thumbnail | null }
  | { op: 'edit'; id: string; body: string; audience: Audience; image?: Thumbnail | null }
  | { op: 'delete'; id: string }

// Check the stored identity, contact and previous post in the write transaction.
// In particular a delayed edit cannot put back a post that was already deleted.
export async function change(
  store: P2pStore,
  owner: string,
  action: Change,
  now: number,
  current: () => boolean
) {
  const tx = store.db.transaction([TABLE, 'self', 'contacts'], 'readwrite')
  const objects = tx.objectStore(TABLE)
  const self = await tx.objectStore('self').get('me')
  if (!self || keyId(self.ik.pk) !== owner || self.moved || self.moving || !current())
    throw new Error('This P2P identity changed or moved.')
  if (action.op === 'follow') {
    const { peer, on } = action
    const old = await objects.get([owner, FOLLOWS])
    const previous = followsOf(old, owner)
    const following = new Set(previous.following)
    if (on) {
      if (peer === owner || !isContact(await tx.objectStore('contacts').get(peer)))
        throw new Error('You can only follow current P2P contacts.')
      following.add(peer)
    } else following.delete(peer)
    if (!current()) throw new Error('This P2P identity changed.')
    const updated = Math.max(now, previous.updated + 1)
    await objects.put({
      ...old,
      owner,
      id: FOLLOWS,
      room: room(owner),
      wire: { following: [...following], updated },
    })
    await tx.done
    return { post: null, shared: false }
  }
  let old: PeerObject | undefined
  let prior: PeerPost | undefined
  if (action.op === 'publish') {
    // Break same-millisecond ties in publication order, including after a restart.
    const latest = await objects.openKeyCursor(postRange(owner), 'prev')
    const id = latest?.key[1].slice(POSTS.length)
    if (isPostId(id)) now = Math.max(now, parseInt(id.slice(0, 12), 16) + 1)
  } else {
    if (isPostId(action.id)) old = await objects.get([owner, POSTS + action.id])
    prior = postOf(old, owner, true) ?? undefined
    if (!prior) throw new Error('This post is no longer available.')
  }
  if (!current()) throw new Error('This P2P identity changed.')
  let post: PeerPost | null = null
  if (action.op !== 'delete') {
    post = makePost(owner, action.body, action.audience, now, prior)
    let thumb = action.image
    if (thumb === undefined && prior?.image && old && 'thumbnail' in old.wire)
      thumb = checkedImage(prior, old.wire.thumbnail)
    if (thumb) {
      if (!store.sealing.on(room(owner))) throw new Error('Encrypted image storage is unavailable.')
      post.image = imageFor(post, thumb)
    }
    const wire = thumb ? { post, thumbnail: b64u(thumb.bytes) } : { post }
    const row = { ...old, owner, id: POSTS + post.id, room: room(owner), wire }
    if (prior) await objects.put(row)
    else await objects.add(row)
  } else {
    // Keep only the key so merging an older backup cannot restore the body.
    await objects.put({ ...old!, wire: { deleted: true } })
  }
  await tx.done
  return { post, shared: prior?.audience === 'contacts' || post?.audience === 'contacts' }
}
