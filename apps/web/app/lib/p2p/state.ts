import { isTimer } from '../message_timer'
import { defaultForum, FORUMS_ENABLED, type ForumActor } from '../forum/rules'
import { validVoiceLimit } from '../voice_capacity'
import { bytesOf } from './canonical'
import { bit, fromWire, hasBit, mayAdmin, outranks as above, type Actor } from '../perms'
import {
  adminMaskOf,
  adminRules,
  automationManagerBits,
  reportManagerBits,
  CHANGE_PROFILE,
  channelPerms,
  everyoneSees,
  canSend,
  textOnlyChannel,
  cmp,
  EVERYONE,
  managesAt,
  permsQ,
  readsAllHistory,
  RULES_NEXT,
  rulesOf,
  skipsSlowMode,
  tiered,
  P as ACL_P,
  resetBit,
  type AclContent,
  type ChanFacts,
  type Rank,
} from './acl/rules'
import type { Membership, MemberSum, RoleSum, Summary } from './acl/summary'
import { AGREED, type Local } from './limits'

// The current state of a P2P server as the page reads it: the mirror of the evaluator's facts
// (acl_room.ts Summary), with the readers the views, gates and gossip use. Values members write
// (names, channels, settings) are read defensively: a malformed or unknown value is ignored.

export const P = ACL_P

export { EVERYONE } from './acl/rules'
export type { Membership }

export type HistoryVis = 'shared' | 'joined'

export const LIMITS = {
  // Live codes of a member without Manage server (the rules cap them per device).
  codesPerMember: AGREED.codesPerDev,
}

// limits.ts `display`: what this device shows of names, topics, labels and reasons members write.
export type DisplayLimits = Local['display']

export const CHANNEL_KINDS: readonly string[] = FORUMS_ENABLED
  ? ['text', 'voice', 'forum']
  : ['text', 'voice']

export interface ChannelContent {
  name: string
  kind: string
  pos: number
  topic?: string
  gone?: true
  restrict_view?: true
  text_only?: true
  sensitive?: true
  restrict_send?: true
  // Slow mode, in seconds.
  slow?: number
  disappear_seconds?: number
  // People in a voice channel. An omitted limit is unlimited.
  userLimit?: number
}

export interface SystemContent {
  ch: string | null
  join: boolean
  leave: boolean
}

export const isShortId = (x: unknown): x is string => bytesOf(x, 8) !== null

const pick = (x: Record<string, unknown>, keys: readonly string[]) => {
  const out: Record<string, unknown> = {}
  for (const k of keys) if (Object.hasOwn(x, k) && x[k] !== undefined) out[k] = x[k]
  return out
}

// The fields of a channel and of the settings this version reads; what we write again keeps
// only these.
const CHANNEL_FIELDS = [
  'name',
  'kind',
  'pos',
  'topic',
  'gone',
  'restrict_view',
  'restrict_send',
  'sensitive',
  'text_only',
  'slow',
  'userLimit',
]
// The timer is an independent register. Reordering or renaming a channel must never vote on it.
export const knownChannel = (c: object) => pick(c as Record<string, unknown>, CHANNEL_FIELDS)

export const knownSettings = (x: object) => {
  const out = pick(x as Record<string, unknown>, ['name', 'color', 'history', 'system'])
  if (out.system !== null && typeof out.system === 'object')
    out.system = pick(out.system as Record<string, unknown>, ['ch', 'join', 'leave'])
  else delete out.system
  return out
}

const text = (x: unknown, max: number) =>
  typeof x === 'string' && x.trim() !== '' ? Array.from(x).slice(0, max).join('') : null
const int = (x: unknown) => (Number.isSafeInteger(x) ? (x as number) : null)

export const memberOf = (s: Summary, ik: string): MemberSum | undefined => s.members[ik]

export const membershipOf = (s: Summary, ik: string): Membership | null => s.members[ik]?.m ?? null

export const isOwner = (s: Summary, ik: string) => s.owners.includes(ik)

export const permsOf = (s: Summary, ik: string) =>
  s.members[ik]?.m === 'join' ? s.members[ik].perms : 0

export const can = (s: Summary, ik: string, bits: number) => (permsOf(s, ik) & bits) !== 0

// Whether `ik` may manage automations and onboarding: an owner, or a member holding the bits.
export const managesAutomationsIn = (s: Summary, ik: string) =>
  isOwner(s, ik) || can(s, ik, automationManagerBits(s.rules))

export const rankOf = (s: Summary, ik: string): Rank => s.members[ik]?.rank ?? [-Infinity, '']

// Whether `ik` outranks `other` (acting on a member needs it).
export const outranks = (s: Summary, ik: string, other: string) =>
  above(tiered(rankOf(s, ik)), tiered(rankOf(s, other)))

// Whether `ik` manages role `id`: Manage roles and a rank above the role.
export const managesRoleOf = (s: Summary, ik: string, id: string) =>
  managesAt(permsOf(s, ik), rankOf(s, ik), roleRank(s, id), rulesOf(s.rules))

// `ik` as the shared admin rules read them: Manage admins is an admin's own flag.
const adminActorOf = (s: Summary, ik: string): Actor => ({
  rank: tiered(rankOf(s, ik)),
  bits:
    fromWire(permsOf(s, ik), rulesOf(s.rules)) |
    (s.members[ik]?.admin?.adm ? bit('ManageAdmins') : 0n),
})

// What `me` may do about the admin of `ik`, a member who is not an owner, in a room whose rules
// have admins: make them one (with some mask), change their mask, or take it away.
export const adminActsOf = (s: Summary, me: string, ik: string) => {
  const none = { appoint: false, set: false, revoke: false }
  if (
    !adminRules(s.rules) ||
    me === ik ||
    membershipOf(s, me) !== 'join' ||
    membershipOf(s, ik) !== 'join' ||
    isOwner(s, ik)
  )
    return none
  const manages = isOwner(s, me) || s.members[me]?.admin?.adm === true
  const cur = s.members[ik].admin
  if (!cur) return { ...none, appoint: manages }
  const mask = adminMaskOf(cur, rulesOf(s.rules))
  const actor = adminActorOf(s, me)
  const target = tiered(rankOf(s, ik))
  return {
    appoint: false,
    set: manages && mayAdmin('set', actor, target, mask, mask),
    revoke: mayAdmin('revoke', actor, target, mask),
  }
}

// Whether `me` may make `ik` an admin with the mask `mask`, or change theirs to it.
export const mayGiveAdmin = (s: Summary, me: string, ik: string, mask: bigint) => {
  const acts = adminActsOf(s, me, ik)
  if (mask === 0n || (!acts.appoint && !acts.set)) return false
  const actor = adminActorOf(s, me)
  const target = tiered(rankOf(s, ik))
  const cur = s.members[ik].admin
  return cur
    ? mayAdmin('set', actor, target, mask, adminMaskOf(cur, rulesOf(s.rules)))
    : mayAdmin('appoint', actor, target, mask)
}

// Any of these opens the member search of a server under its rules, the bit that resets server
// profiles there among them (Kick stands in for it up to rules 4).
export const searchBits = (rules: unknown) =>
  P.Kick | P.TimeoutMembers | P.ManageRoles | resetBit(rules)

// Whether `ik` may reset the room profile of `other`, or lift its lock: an owner, or a member
// with the bit the room's rules ask for who outranks them. Never one's own, never an owner's.
export const mayResetProfile = (s: Summary, ik: string, other: string) =>
  ik !== other &&
  s.members[other]?.m === 'join' &&
  !isOwner(s, other) &&
  (isOwner(s, ik) || (can(s, ik, resetBit(s.rules)) && outranks(s, ik, other)))

// Whether `ik` may set a room profile of their own: from the rules that read Change server
// profile, a member who holds it.
export const mayChangeProfile = (s: Summary, ik: string) =>
  isOwner(s, ik) || s.rules === null || s.rules < RULES_NEXT || can(s, ik, CHANGE_PROFILE)

export const membersOf = (s: Summary) => Object.entries(s.members).map(([ik, m]) => ({ ik, ...m }))

export const nameOf = (
  s: Summary,
  lim: Pick<DisplayLimits, 'name'>
): { name: string; color: number | null } | null => {
  const n = text(s.settings?.name, lim.name)
  if (!n) return null
  return { name: n, color: roomColor(s) }
}

// The room's colour (`settings.color`), when it holds a valid one.
export const roomColor = (s: Summary): number | null => {
  const c = int(s.settings?.color)
  return c !== null && c >= 0 && c <= 0xffffff ? c : null
}

export const historyOf = (s: Summary): HistoryVis => {
  const h = s.settings?.history
  return h === undefined || h === 'shared' ? 'shared' : 'joined'
}

// What `ik` is sent of the room: everything (`shared`), or in some channel only what belongs to
// their own history (`joined`), where each content event is asked about.
export const historyFor = (s: Summary, ik: string, rules = rulesOf(s.rules)): HistoryVis =>
  readsAllHistory(chanFactsOf(s), ik, historyOf(s) === 'joined', rules) ? 'shared' : 'joined'

// Live channels of a kind this version knows, in display order.
export const channelsOf = (s: Pick<Summary, 'channels' | 'rules'>, lim: DisplayNames) => {
  const out: ({ id: string } & ChannelContent)[] = []
  for (const [id, c] of Object.entries(s.channels)) {
    const name = text(c.name, lim.name)
    const kind = typeof c.kind === 'string' ? c.kind : 'text'
    if (!isShortId(id) || !name || c.gone === true || !CHANNEL_KINDS.includes(kind)) continue
    const ch: { id: string } & ChannelContent = { id, name, kind, pos: int(c.pos) ?? 0 }
    const topic = text(c.topic, lim.topic)
    if (topic) ch.topic = topic
    if (textOnlyChannel(s.rules, c)) ch.text_only = true
    if (c.sensitive === true) ch.sensitive = true
    if (c.restrict_view === true) ch.restrict_view = true
    if (c.restrict_send === true) ch.restrict_send = true
    if (isTimer(c.disappear_seconds)) ch.disappear_seconds = c.disappear_seconds
    const slow = int(c.slow)
    if (slow !== null && slow > 0) ch.slow = slow
    if (kind === 'voice' && validVoiceLimit(c.userLimit) && c.userLimit > 0)
      ch.userLimit = c.userLimit
    out.push(ch)
  }
  return out.sort((a, b) => a.pos - b.pos || (a.id < b.id ? -1 : 1))
}

export const channelOf = (s: Summary, id: string) => {
  const c = s.channels[id]
  return c && c.gone !== true ? c : undefined
}

export const canBypassVoiceLimit = (rules: unknown, mask: bigint, manager: boolean) =>
  rulesOf(rules) < RULES_NEXT ? manager : hasBit(mask, bit('MoveMembers'))

type DisplayNames = Pick<DisplayLimits, 'name' | 'topic'>
type SystemSource = Pick<Summary, 'channels' | 'rules' | 'settings'>

// The text channel the server picked for its join and leave lines; null while none is picked
// (or the picked one is gone) and they go to the first text channel.
export const systemPick = (s: SystemSource, lim: DisplayNames): string | null => {
  const sys = s.settings?.system as Partial<SystemContent> | undefined
  if (typeof sys?.ch !== 'string') return null
  return channelsOf(s, lim).some(c => c.kind === 'text' && c.id === sys.ch) ? sys.ch : null
}

export const systemOf = (s: SystemSource, lim: DisplayNames): SystemContent => {
  const sys = s.settings?.system as Partial<SystemContent> | undefined
  const first = () => channelsOf(s, lim).find(c => c.kind === 'text')?.id ?? null
  return {
    ch: systemPick(s, lim) ?? first(),
    join: typeof sys?.join === 'boolean' ? sys.join : true,
    leave: typeof sys?.leave === 'boolean' ? sys.leave : true,
  }
}

// Only these ACL events have a shared line. Local automation text has its own row.
export const systemLine = (t: string, sys: SystemContent) => {
  if (t === 'store') return 'storage'
  if (sys.join && (t === 'genesis' || t === 'join')) return 'join'
  if (sys.leave && (t === 'leave' || t === 'kick' || t === 'ban')) return 'leave'
  return null
}

// Members who can moderate (gossip weighs them up).
export const MOD_BITS = P.Kick | P.Ban | P.ManageMessages

// Manage reports on the wire: a display bit, held by owners.
export const REPORTS = 268435456

// Whether `ik` gets the room's reports: an owner or a holder of Manage reports (in rooms on
// earlier rules, a moderator too).
export const managesReports = (s: Summary, ik: string) =>
  membershipOf(s, ik) === 'join' && can(s, ik, reportManagerBits(s.rules))

// The summary as channel permissions read it (acl/rules.ts channelPerms).
// Built once per summary (summaries are replaced, never changed): search and every page load ask.
const facts = new WeakMap<Summary, ChanFacts>()
export const chanFactsOf = (s: Summary): ChanFacts => {
  let F = facts.get(s)
  if (!F) facts.set(s, (F = buildChanFacts(s)))
  return F
}

// Whether `ik` is timed out at `now`, as the room's state has it.
export const timedOut = (s: Summary, ik: string, now: number) =>
  (s.members[ik]?.timeoutUntil ?? -Infinity) > now

// Where a room's signed docs go: the first text channel everyone in the server sees.
export const docChannel = (s: Summary, lim: DisplayNames) => {
  const F = chanFactsOf(s)
  return (
    channelsOf(s, lim)
      .filter(c => c.kind === 'text')
      .find(c => everyoneSees(F, c.id))?.id ?? null
  )
}

const buildChanFacts = (s: Summary): ChanFacts => ({
  owners: new Set(s.owners),
  bits: { get: (R: string) => (R === EVERYONE ? s.everyone : s.roles[R]?.bits) },
  holds: { get: (ik: string) => (s.members[ik]?.m === 'join' ? s.members[ik].roles : undefined) },
  admins: { get: (ik: string) => (s.members[ik]?.m === 'join' ? s.members[ik].admin : undefined) },
  overwrites: new Map(
    Object.entries(s.overwrites ?? {}).map(([ch, o]) => [
      ch,
      new Map(Object.entries(o).map(([subj, x]) => [subj, x as unknown as AclContent])),
    ])
  ),
  channels: new Map(Object.entries(s.channels)),
  rules: s.rules ?? undefined,
})

// Presentation and the locked signer use the same live permissions. Historical events
// additionally take concurrent role removals at their own frontier into account.
export function forumAccess(s: Summary, id: string, ch: string, now: number, f = chanFactsOf(s)) {
  const member = s.members[id]
  const manage = !!(permsQ(f, id) & P.ManageChannels)
  const actor: ForumActor = {
    id,
    roles: member?.roles ?? [],
    send: member?.m === 'join' && canSend(f, id, ch) && (member.timeoutUntil ?? 0) <= now,
    moderator: manage || !!(channelPerms(f, id, ch) & P.ManageMessages),
  }
  return { actor, manage, options: s.forums?.[ch] ?? defaultForum }
}

// `ik`'s permissions in channel `ch` (owners and Manage channels have every bit).
export const channelPermsOf = (s: Summary, ik: string, ch: string, F = chanFactsOf(s)) =>
  channelPerms(F, ik, ch)

// What `ik` holds in channel `ch` as the shared permission rules read it (`timedOut`: while a
// timeout of theirs runs, only what it keeps). Up to rules 4 the
// room decides deletes, pins and everyone mentions by the member's permissions whatever the
// channel says, and whoever slow mode leaves out there also holds Bypass slow mode.
export const channelMaskOf = (
  s: Summary,
  ik: string,
  ch: string,
  F = chanFactsOf(s),
  timedOut = false
) => {
  const rules = rulesOf(F.rules)
  const mask = fromWire(channelPerms(F, ik, ch, rules, timedOut), rules)
  if (rules >= RULES_NEXT || !hasBit(mask, bit('ViewChannels'))) return mask
  const roomWide = ['DeleteMessages', 'PinMessages', 'MentionEveryone']
    .map(bit)
    .reduce((a, b) => a | b, 0n)
  const held = fromWire(permsQ(F, ik), rules) & roomWide
  const base = (mask & ~roomWide) | held
  return skipsSlowMode(F, ik, ch, rules) ? base | bit('BypassSlowmode') : base
}

// Roles, the highest first (rank order, position, then id).
export const rolesOf = (s: Summary): ({ id: string } & RoleSum)[] =>
  Object.entries(s.roles)
    .map(([id, r]) => ({ id, ...r }))
    .sort((a, b) => b.pos - a.pos || (a.id < b.id ? 1 : a.id > b.id ? -1 : 0))

// A role's rank.
export const roleRank = (s: Summary, id: string): Rank => [s.roles[id]?.pos ?? -1, id]

// The highest of `ik`'s roles, or null.
export const topRoleOf = (s: Summary, ik: string): string | null => {
  let best: string | null = null
  for (const R of s.members[ik]?.roles ?? [])
    if (s.roles[R] && (best === null || cmp(roleRank(s, R), roleRank(s, best)) > 0)) best = R
  return best
}
