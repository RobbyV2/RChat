import { registerKept, registerRead } from './register_read'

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
export function validFollow(c: Fields): boolean {
  return registerRead('follow', c).valid
}

export function validFollower(c: Fields): boolean {
  return registerRead('follower', c).valid
}

export function followOf(c: Fields | undefined): SourceSubscription | null {
  return c ? registerRead<SourceSubscription>('follow', c).read : null
}

export function followerOf(c: Fields | undefined): SourceFollower | null {
  return c ? registerRead<SourceFollower>('follower', c).read : null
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
  if (side === 'source') return registerKept('follower', values)
  const limits: Record<string, number> = {}
  for (const { c } of values) {
    if (typeof c.ch !== 'string' || c.ch in limits) continue
    const local = intake(c.ch)
    if (typeof local === 'number') limits[c.ch] = local
  }
  return registerKept('follow', values, limits)
}

// The read position is chosen by the evaluator after checking the writer's authority.
export interface FollowStamp {
  event: string
  at: number
  gone: boolean
}
