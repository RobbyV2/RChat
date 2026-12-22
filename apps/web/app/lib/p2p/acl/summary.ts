// The page stores the current summary and applies deltas from the worker.
import { CATEGORIES_MAX, SEPARATORS_MAX, SUM_SHAPE as STORED_SHAPE } from './constants.gen'
import { FORUMS_ENABLED, type ForumOptions } from '../../forum/rules'
import type { FollowStamp } from '../follow_records'
import type { ResetFact } from '../../profile_reset'
import type { CategoryStyle, ProfilesMode, SeparatorStyle } from '../../types'
import type { AclContent, AdminFact, Rank } from './rules'

// The shape of the page's summary: a cached one of another shape is not used.
export const SUM_SHAPE = FORUMS_ENABLED ? STORED_SHAPE + 1 : STORED_SHAPE
export { CATEGORIES_MAX, SEPARATORS_MAX }

export type Membership = 'invite' | 'join' | 'leave' | 'ban'

export interface MemberSum {
  m: Membership
  rank: Rank
  perms: number
  roles: string[]
  devs: string[]
  profile: AclContent | null
  // The effective removal of someone who is out (kick, ban, leave), who made it, its type and
  // time.
  rem?: string
  by?: string
  remT?: string
  remTs?: number
  // Pending invites (add event ids), and who made them.
  adds?: string[]
  inviters?: string[]
  // The time and id of the live join (or genesis) that started a member's membership.
  joinTs?: number
  joinId?: string
  // The resets of their room profile that count: what they hide, and the lock.
  reset?: ResetFact
  // The account binding a member posted last: its profile's, else its join's (badge.ts).
  binding?: string
  // Who let a member in: the author of the invite its live join used (for one out with no removal
  // of its own, its latest join), and the issuer of the code that invite named (removals that
  // reach invitees).
  via?: string
  code?: string
  // The code that invite named (its id) and the label the code was made with.
  codeId?: string
  codeLabel?: string
  // The highest rank among the effective bans of a banned member (unban needs at least it).
  banRank?: Rank
  // A ban that ends by itself: when the last of the standing bans ends (ms) and who made that
  // ban. Absent while any standing ban has no end.
  banUntil?: number
  banBy?: string
  // The reason the standing bans give (`banReason`).
  banReason?: string
  // A member timed out: when it ends (ms), who made it and the reason given.
  timeoutUntil?: number
  timeoutBy?: string
  timeoutReason?: string
  // A member who is an admin: the management bits given and whether they manage admins.
  admin?: AdminFact
  // An invitee whose invites are all a non-owner's that no third member acknowledged yet: its
  // join waits (W3(e)).
  waits?: true
}

export interface RoleSum {
  pos: number
  bits: number
  name?: string
  color?: number
  // How it shows (display only): its icon (an emoji, '' for none), whether its members show
  // as a group of their own, whether it colors their names, and its display position (null
  // follows its position).
  icon?: string
  hoist?: boolean
  tint?: boolean
  ment?: boolean
  disappear_seconds?: number
  dpos?: number | null
  // The fields of its latest `role_meta` this version doesn't know, kept by the next write.
  extra?: Record<string, unknown>
}

// A channel overwrite (`chperm`) that allows or denies something.
export interface OverSum {
  allow: number
  deny: number
}

// A category: its name, place and header style, and the fields of its latest write this
// version doesn't know (a style it doesn't know among them), kept by the next write.
export interface CategorySum {
  name: string
  pos: number
  style?: CategoryStyle
  extra?: Record<string, unknown>
}

// A separator of the channel list: its label, how its line is drawn, its category (null for
// none) and place among the channels (`pos`, the same order as theirs), with the fields of its
// latest write this version doesn't know.
export interface SeparatorSum {
  label: string
  style?: SeparatorStyle
  cat: string | null
  pos: number
  extra?: Record<string, unknown>
}

// The category of a channel (`cat`, null for none) and whether its overwrites copy the
// category's (`sync`), with the fields of its latest write this version doesn't know.
export interface ChcatSum {
  cat: string | null
  sync: boolean
  extra?: Record<string, unknown>
}

export interface CodeSum {
  a: string
  h: string
  label?: string
  exp?: number
  // The channel it lands in, and how many people it lets in (read at display; malformed ones
  // count as absent).
  ch?: string
  max?: number
}

export interface Summary {
  // null: no genesis held yet; unrecognized versions are read-only.
  rules: number | null
  owners: string[]
  creator: string | null
  // When the server was made (its genesis), ms; absent before the genesis is held.
  born?: number
  members: Record<string, MemberSum>
  roles: Record<string, RoleSum>
  everyone: number
  channels: Record<string, AclContent>
  // Overwrites by channel, then subject (`r:<role>`, `u:<ik>`).
  overwrites: Record<string, Record<string, OverSum>>
  categories: Record<string, CategorySum>
  chcats: Record<string, ChcatSum>
  separators: Record<string, SeparatorSum>
  settings: AclContent | null
  // What members may set in their room profile; null (no write counts) reads as everything.
  profiles: ProfilesMode | null
  // The server's description and icon, as written (read with `p2pAbout`).
  about: AclContent | null
  // The `store` register: whether devices store the room's events sealed. Null: never set.
  store: AclContent | null
  // Who sees the member list, as written (read with `parseP2pMemberList`).
  memberList: AclContent | null
  colors: AclContent | null
  // The room's feature choices, as written (read with `switchMap`).
  forums?: Record<string, ForumOptions>
  channelFeatures: Record<string, AclContent>
  intake: Record<string, AclContent>
  annc: Record<string, AclContent>
  followWrites: Record<string, FollowStamp>
  fol: Record<string, AclContent>
  fwr: Record<string, AclContent>
  hooks: Record<string, AclContent>
  hooksOut: Record<string, AclContent>
  frames: Record<string, AclContent>
  guestMods: Record<string, AclContent>
  features: AclContent | null
  joinMode: AclContent | null
  joins: AclContent | null
  files: AclContent | null
  autoState: AclContent | null
  visitors: AclContent | null
  codes: Record<string, CodeSum>
  upgraded: boolean
  // Admitted upgrades, and devices with a fork point (evidence against them).
  upgrades: string[]
  forks: string[]
  heads: string[]
  count: number
  // ACL events an owner posted (a new copy's members acknowledge its carry-over by them).
  ownerCount: number
}

// Records keyed by ids and strings members pick (channel ids, overwrite subjects, ban targets):
// without a prototype, so a key like `__proto__` is only a key.
export const dict = <T>(): Record<string, T> => Object.create(null) as Record<string, T>

type Keyed =
  | 'members'
  | 'roles'
  | 'channels'
  | 'overwrites'
  | 'categories'
  | 'chcats'
  | 'forums'
  | 'channelFeatures'
  | 'intake'
  | 'annc'
  | 'followWrites'
  | 'fol'
  | 'fwr'
  | 'hooks'
  | 'hooksOut'
  | 'frames'
  | 'guestMods'
  | 'separators'
  | 'codes'
const KEYED: readonly Keyed[] = [
  'members',
  'roles',
  'channels',
  'overwrites',
  'categories',
  'chcats',
  'forums',
  'channelFeatures',
  'intake',
  'annc',
  'followWrites',
  'fol',
  'fwr',
  'hooks',
  'hooksOut',
  'frames',
  'guestMods',
  'separators',
  'codes',
]

export interface SumDelta {
  top?: Partial<Omit<Summary, Keyed>>
  put?: Partial<{ [K in Keyed]: Summary[K] }>
  del?: Partial<Record<Keyed, string[]>>
}

export const emptySummary = (): Summary => ({
  rules: null,
  owners: [],
  creator: null,
  members: dict(),
  roles: dict(),
  everyone: 0,
  channels: dict(),
  overwrites: dict(),
  categories: dict(),
  chcats: dict(),
  separators: dict(),
  settings: null,
  profiles: null,
  about: null,
  store: null,
  memberList: null,
  colors: null,
  features: null,
  ...(FORUMS_ENABLED ? { forums: dict() } : {}),
  channelFeatures: dict(),
  intake: dict(),
  annc: dict(),
  followWrites: dict(),
  fol: dict(),
  fwr: dict(),
  hooks: dict(),
  hooksOut: dict(),
  frames: dict(),
  guestMods: dict(),
  joinMode: null,
  joins: null,
  files: null,
  autoState: null,
  visitors: null,
  codes: dict(),
  upgraded: false,
  upgrades: [],
  forks: [],
  heads: [],
  count: 0,
  ownerCount: 0,
})

// Ranks hold the infinities of owners and non-members; what is stored (and exported as JSON)
// writes them as +-2^53, which no position (a safe integer) can be.
export const BIG = 2 ** 53
const mapNumbers = <T>(x: T, to: (n: number) => number | null): T => {
  if (typeof x === 'number') return to(x) as T
  if (Array.isArray(x)) return x.map(item => mapNumbers(item, to)) as T
  if (typeof x !== 'object' || x === null) return x
  const out: Record<string, unknown> = {}
  for (const [key, field] of Object.entries(x))
    if (field !== undefined) out[key] = mapNumbers(field, to)
  return out as T
}
export const toStored = <T>(x: T): T =>
  mapNumbers(x, n => (n === Infinity ? BIG : n === -Infinity ? -BIG : Number.isNaN(n) ? null : n))
export const fromStored = <T>(x: T): T =>
  mapNumbers(x, n => (n === BIG ? Infinity : n === -BIG ? -Infinity : n))

// Whether two summaries hold the same state, whatever the order of their keys and of the lists
// that are sets (a member's roles and devices; a cache and a fresh replica list them apart).
const SETS = new Set(['roles', 'devs', 'adds', 'inviters', 'upgrades', 'forks', 'heads'])
const norm = (x: unknown, k = ''): unknown => {
  if (Array.isArray(x)) {
    const out = x.map(v => norm(v))
    return SETS.has(k) ? out.map(v => JSON.stringify(v)).sort() : out
  }
  if (x === null || typeof x !== 'object') return x
  const out = dict<unknown>()
  for (const key of Object.keys(x).sort()) out[key] = norm((x as Record<string, unknown>)[key], key)
  return out
}
export const canonicalSummary = (s: Summary) => JSON.stringify(norm(toStored(s)))
export const sameSummary = (a: Summary, b: Summary) => canonicalSummary(a) === canonicalSummary(b)

const json = (x: unknown) =>
  JSON.stringify(x, (_k, v: unknown) =>
    typeof v === 'number' && !Number.isFinite(v) ? `#${String(v)}` : v
  )

export const diffSummary = (a: Summary, b: Summary): SumDelta | null => {
  const out: SumDelta = {}
  const top: Record<string, unknown> = {}
  for (const k of Object.keys(b) as (keyof Summary)[]) {
    if ((KEYED as readonly string[]).includes(k)) continue
    if (json(a[k]) !== json(b[k])) top[k] = b[k]
  }
  if (Object.keys(top).length) out.top = top as SumDelta['top']
  for (const k of KEYED) {
    const x = (a[k] ?? {}) as Record<string, unknown>
    const y = (b[k] ?? {}) as Record<string, unknown>
    const put = dict<unknown>()
    // an entry the kept summary shares (the same object) is unchanged
    for (const [id, v] of Object.entries(y))
      if (!Object.hasOwn(x, id) || (x[id] !== v && json(x[id]) !== json(v))) put[id] = v
    const del = Object.keys(x).filter(id => !Object.hasOwn(y, id))
    if (Object.keys(put).length) (out.put ??= {})[k] = put as never
    if (del.length) (out.del ??= {})[k] = del
  }
  return out.top || out.put || out.del ? out : null
}

export const applySummary = (s: Summary, d: SumDelta | null | undefined): Summary => {
  if (!d) return s
  const next: Summary = { ...s, ...(d.top ?? {}) }
  for (const k of KEYED) {
    const put = d.put?.[k]
    const del = d.del?.[k]
    if (!put && !del) continue
    const m = Object.assign(dict<unknown>(), s[k] as Record<string, unknown>, put ?? {})
    for (const id of del ?? []) delete m[id]
    ;(next as unknown as Record<string, unknown>)[k] = m
  }
  return next
}
