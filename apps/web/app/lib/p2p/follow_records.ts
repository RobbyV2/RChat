import { bytesOf, utf8 } from './canonical'
import { isKeyId } from './keys'
import { AGREED } from './limits'

export interface SourceSubscription {
  id: string
  ch: string
  src: string
  sch: string
  rn: string
  cn: string
  keeper: string
}

export interface SourceFollower {
  id: string
  ch: string
  dn: string
}

type Fields = Record<string, unknown>
export const followText = (x: unknown, max: number): x is string =>
  typeof x === 'string' && x.length > 0 && Array.from(x).length <= max
const validKey = (c: Fields) =>
  bytesOf(c.id, 16) !== null && bytesOf(c.ch, 8) !== null && utf8(JSON.stringify(c)).length <= 4096

export function validFollow(c: Fields): boolean {
  return (
    validKey(c) &&
    (c.gone === true ||
      ((c.gone === undefined || c.gone === false) &&
        bytesOf(c.src, 32) !== null &&
        bytesOf(c.sch, 8) !== null &&
        followText(c.rn, 96) &&
        followText(c.cn, 96) &&
        isKeyId(c.keeper)))
  )
}

export function validFollower(c: Fields): boolean {
  return (
    validKey(c) &&
    (c.gone === true || ((c.gone === undefined || c.gone === false) && followText(c.dn, 96)))
  )
}

export function followOf(c: Fields | undefined): SourceSubscription | null {
  if (!c || c.gone || !validFollow(c)) return null
  const { id, ch, src, sch, rn, cn, keeper } = c
  return typeof id === 'string' &&
    typeof ch === 'string' &&
    typeof src === 'string' &&
    typeof sch === 'string' &&
    typeof rn === 'string' &&
    typeof cn === 'string' &&
    typeof keeper === 'string'
    ? { id, ch, src, sch, rn, cn, keeper }
    : null
}

export function followerOf(c: Fields | undefined): SourceFollower | null {
  if (!c || c.gone || !validFollower(c)) return null
  const { id, ch, dn } = c
  return typeof id === 'string' && typeof ch === 'string' && typeof dn === 'string'
    ? { id, ch, dn }
    : null
}

export interface RegisterWrite<T extends Fields> {
  id: string
  ts: number
  c: T
}

// Apply the agreed room and channel limits after choosing one signed value per subscription.
export function keptFollows<T extends Fields>(
  values: readonly RegisterWrite<T>[],
  side: 'source' | 'destination',
  intake: (ch: string) => unknown
): ReadonlyMap<string, T> {
  const sorted = [...values].sort(
    (a, b) => a.ts - b.ts || (a.id < b.id ? -1 : a.id === b.id ? 0 : 1)
  )
  const counts = new Map<string, number>()
  const kept = new Map<string, T>()
  for (const write of sorted) {
    const c = write.c
    if (typeof c.id !== 'string' || typeof c.ch !== 'string' || c.gone === true) continue
    const n = counts.get(c.ch) ?? 0
    const local = side === 'destination' ? intake(c.ch) : null
    const cap =
      side === 'source'
        ? AGREED.followersPerChannel
        : typeof local === 'number' && local > 0
          ? Math.min(local, AGREED.followsPerChannel)
          : AGREED.followsPerChannel
    if (n >= cap) continue
    counts.set(c.ch, n + 1)
    kept.set(c.id, c)
    if (side === 'destination' && kept.size === AGREED.followsPerRoom) break
  }
  return kept
}

// The read position is chosen by the evaluator after checking the writer's authority.
export interface FollowStamp {
  event: string
  at: number
  gone: boolean
}
