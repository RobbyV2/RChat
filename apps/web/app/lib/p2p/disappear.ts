import type { EventRecord } from './db'
import { b64u, utf8 } from './canonical'
import { sha256 } from '../crypto/hash'
import { expiryOf, isTimer } from '../message_timer'

// A timed delivery keeps only a receipt, so a restart cannot recreate it from
// the original channel. No sender name, source address, text or media goes in it.
export const copyReceipt = (follow: string, original: string) =>
  b64u(sha256(utf8(`rchat-timed-copy\0${follow}\0${original}`)))

// A future clock cannot buy more time. A late delivery gets the remainder only.
export const expiresMs = (sent: number, received: number, seconds: unknown) =>
  isTimer(seconds) ? expiryOf(sent, seconds * 1000, received) : undefined

export const expired = (r: Pick<EventRecord, 'disappearAt' | 'expired'>, now: number) =>
  r.expired === true || (r.disappearAt !== undefined && r.disappearAt <= now)

// An edit, poll action or reaction goes with the post, a reply with its thread root.
export function shorten(r: Pick<EventRecord, 'disappearAt'>, until: number | undefined) {
  if (until === undefined || (r.disappearAt !== undefined && r.disappearAt <= until)) return false
  r.disappearAt = until
  return true
}

// Out-of-order backfill may deliver a reply before its root, or an edit before
// either one. Until the dependency is known, keep it out of durable side effects.
// Follow at most two edges, regardless of what the sender put on the wire.
export async function mayKeepCopy(
  rec: EventRecord,
  get: (id: string) => Promise<EventRecord | undefined>
) {
  if (rec.disappearAt !== undefined || rec.expired) return false
  if (rec.type === 'fedit' && !rec.target) return false
  const post = rec.target ? await get(rec.target) : rec
  if (!post || post.room !== rec.room || post.disappearAt !== undefined || post.expired)
    return false
  if (!post.thread) return true
  const root = await get(post.thread)
  return !!root && root.room === rec.room && root.disappearAt === undefined && !root.expired
}
