import { isRecord } from '../../bytes'
import { isInt } from '../canonical'
import { isKeyId } from '../keys'
import type { Sealing } from '../sealed_db'
import { isPostId, readPost, type ProfileWire } from './model'
import { checkedImage } from './image'

// Reuse the sealed, identity-keyed object table so rekeying and encrypted moves
// include these records. The prefixes cannot be letter ids (base64url). They
// have no mailbox, thread or outbox entries and never participate in delivery.
export const TABLE = 'letters_objects'
export const POSTS = 'profile/post/'
export const FOLLOWS = 'profile/follows'
export const room = (owner: string) => 'profile:' + owner

// Require a usable device key before opening a transaction with image rows,
// including an encrypted move to a device with optional sealing.
export async function sealImages(sealing: Sealing | undefined, owner: string) {
  const name = room(owner)
  await sealing?.setRoom(name, true)
  if (!sealing?.on(name)) throw new Error('This device cannot store encrypted profile images.')
}

export function hasPostImage(row: unknown) {
  return (
    isRecord(row) &&
    typeof row.id === 'string' &&
    row.id.startsWith(POSTS) &&
    isRecord(row.wire) &&
    'thumbnail' in row.wire
  )
}

export function profileWire(row: unknown, owner: string): ProfileWire | null {
  if (
    !isRecord(row) ||
    row.unreadable ||
    row.owner !== owner ||
    row.room !== room(owner) ||
    !isRecord(row.wire)
  )
    return null
  const { wire, id } = row
  if (id === FOLLOWS) {
    if ('thumbnail' in wire || 'post' in wire) return null
    const { following, updated } = wire
    return isInt(updated) && Array.isArray(following) && following.every(isKeyId)
      ? { following, updated }
      : null
  }
  if (typeof id !== 'string' || !id.startsWith(POSTS)) return null
  if (wire.deleted === true)
    return !('post' in wire) && !('thumbnail' in wire) && isPostId(id.slice(POSTS.length))
      ? { deleted: true }
      : null
  const post = readPost(wire.post, owner, true)
  if (!post || id !== POSTS + post.id) return null
  if (post.image || wire.thumbnail !== undefined) {
    if (typeof wire.thumbnail !== 'string' || !checkedImage(post, wire.thumbnail)) return null
    return { post, thumbnail: wire.thumbnail }
  }
  return { post }
}

// A reset changes the key in the same database. The device move must never
// export old profiles under the new identity, or import another owner's rows.
export function transferableObject(row: unknown, owner: string | null) {
  if (!isRecord(row) || typeof row.id !== 'string' || !row.id.startsWith('profile/')) return true
  return owner !== null && profileWire(row, owner) !== null
}

// The normal transfer merge only inserts missing keys. A newer edit or a
// deletion must also replace a copy that was already on the destination.
export function newerProfileObject(have: unknown, incoming: unknown, owner: string) {
  const next = profileWire(incoming, owner)
  if (!next) return false
  const prev = profileWire(have, owner)
  if (!prev || 'deleted' in prev) return false
  if ('deleted' in next) return true
  if ('following' in next) return 'following' in prev && next.updated > prev.updated
  if (!('post' in prev)) return false
  const a = prev.post
  const b = next.post
  const delta = (b.edited ?? b.created) - (a.edited ?? a.created)
  return delta > 0 || (delta === 0 && b.audience === 'only_me' && a.audience === 'contacts')
}
