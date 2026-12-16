import { validAnnouncement } from '../announcements'
import { validIntake } from '../channel_follows'
import { isRecord } from '../../bytes'
import { bytesOf, canonical, isInt } from '../canonical'
import { AGREED, LOCAL, type Agreed, type Local } from '../limits'
import type { EvalResult, Facts, FactsQ } from './facts'
import {
  bit,
  channelMask,
  checkBitsEdit,
  checkOverwriteEdit,
  fromWire,
  hasBit,
  managesRole,
  mayAssign,
  mayCreateInvite,
  mayModerate,
  mayRevokeInvite,
  mayUnassign,
  mayUnban,
  mayAdmin,
  outranks as above,
  registry,
  serverBits,
  toWire,
  type Actor,
  type Rank as PermRank,
  type Who,
} from '../../perms'

// The rules of P2P server ACL events: event classes, the Authority column (what
// an event relies on, so what a deny can take away), the guards (admission only) and the
// protection predicates. A port of the reference model's model.ts.

export type Rank = readonly [number, string]
export const TOP: Rank = [Infinity, '']
export const BOT: Rank = [-1, '']
export const NEG: Rank = [-Infinity, '']
export const cmp = (a: Rank, b: Rank) =>
  a[0] !== b[0] ? (a[0] < b[0] ? -1 : 1) : a[1] < b[1] ? -1 : a[1] > b[1] ? 1 : 0
export const gt = (a: Rank, b: Rank) => cmp(a, b) > 0
export const minR = (a: Rank, b: Rank) => (cmp(a, b) <= 0 ? a : b)
export const rkey = (r: Rank) => `${r[0]}/${r[1]}`

export const P = {
  ManageChannels: 1,
  ManageMessages: 2,
  Kick: 4,
  ManageServer: 8,
  ManageRoles: 16,
  Ban: 32,
  Invite: 64,
  MentionEveryone: 128,
  ViewChannel: 256,
  SendMessages: 512,
  TimeoutMembers: 16777216,
} as const
export const KICK = P.Kick
export const BAN = P.Ban
export const ROLES = P.ManageRoles
export const INVITE = P.Invite
export const SERVER = P.ManageServer
export const CHANNELS = P.ManageChannels
export const MESSAGES = P.ManageMessages
export const MENTION = P.MentionEveryone
export const SEND = P.SendMessages
export const VIEW = P.ViewChannel
// Reset server profiles: read from rules RULES_NEXT on. Up to rules 4, Kick stands in for it.
export const PROFILES = 8388608
export const TIMEOUT = P.TimeoutMembers
// Change server profile: read from rules RULES_NEXT on. Before, every member may.
export const CHANGE_PROFILE = 4194304
export const ALL = 0x7fffffff
export const MODBITS = KICK | BAN | ROLES | CHANNELS | SERVER | MESSAGES
export const EVERYONE = 'everyone'
export const RULES_VERSION = 6
// The rules version text-only channels come with.
export const RULES_TEXT_ONLY = 4
// The rules version from which channel permissions follow the hosted semantics, and bans,
// timeouts and profiles have permissions and terms of their own.
export const RULES_NEXT = 5
// The rules version from which a poll needs Create polls.
export const RULES_POLLS = 6
// The rules version from which reading a channel's earlier messages is a permission of its own.
export const RULES_HISTORY = 6
// The rules version from which a room has admins (`admin`), a closed room takes in nobody new
// (`join_mode`), and reports, webhooks and automations are managed by their own permission.
export const RULES_ADMINS = 6
// The rules version from which control events after the genesis carry the identity's hybrid
// signature (event_v2.ts), and a room pins each identity at the first hybrid key it sees for it
// (acl/admit.ts).
export const RULES_QUANTUM = 6
export const quantumRules = (rules: unknown): boolean =>
  typeof rules === 'number' && rules >= RULES_QUANTUM
export const knownRules = (rules: unknown) =>
  rules === 2 || rules === RULES_TEXT_ONLY || rules === RULES_NEXT || rules === RULES_VERSION
// The rules version permissions are decided under: a room's own, or the current one.
export const rulesOf = (rules: unknown): number =>
  knownRules(rules) ? (rules as number) : RULES_VERSION
const atNext = (rules: unknown) => typeof rules === 'number' && rules >= RULES_NEXT
// Whether a room of these rules has text-only channels and checks what a message holds.
export const textOnlyRules = (rules: unknown) =>
  typeof rules === 'number' && rules >= RULES_TEXT_ONLY
// The bit a moderator needs to reset another member's room profile under `rules`.
export const resetBit = (rules: unknown) =>
  typeof rules === 'number' && rules >= RULES_NEXT ? PROFILES : KICK
// Whether `a` may set a room profile of their own under `rules`, holding what `F` says.
export const changesProfile = (
  rules: unknown,
  F: Pick<FactsQ, 'owners' | 'bits' | 'holds'>,
  a: string
) => !atNext(rules) || (permsQ(F, a) & CHANGE_PROFILE) !== 0
const wireAt = (rules: number, ...names: string[]) =>
  toWire(
    names.map(bit).reduce((a, b) => a | b, 0n),
    rules
  )
const wireOf = (...names: string[]) => wireAt(RULES_NEXT, ...names)
// Whether a room of these rules has admins, closed rooms and managers of their own.
export const adminRules = (rules: unknown) => typeof rules === 'number' && rules >= RULES_ADMINS
// The bit giving and taking roles needs under `rules`: Assign roles from RULES_NEXT on, Manage
// roles before.
export const assignBit = (rules: unknown) => (atNext(rules) ? wireOf('AssignRoles') : ROLES)
// What sending covered and what viewing covered before channels had bits of their own, as wire
// bits of the rules that have them.
export const followManagerBits = () => SERVER | wireOf('ManageWebhooks')
export const managesFollows = (facts: Pick<FactsQ, 'owners' | 'bits' | 'holds'>, who: string) =>
  facts.owners.has(who) || (permsQ(facts, who) & followManagerBits()) !== 0
// The bits that make a manager of a room's reports, webhooks or automations besides owners:
// their own permission, and in rooms on rules before RULES_ADMINS also what stood in for it
// (Kick, Ban or Manage messages for reports, Manage server for the others).
export const reportManagerBits = (rules: unknown) =>
  adminRules(rules) ? wireOf('ManageReports') : KICK | BAN | MESSAGES | wireOf('ManageReports')
export const hookManagerBits = (rules: unknown) =>
  adminRules(rules) ? wireOf('ManageWebhooks') : SERVER | wireOf('ManageWebhooks')
export const automationManagerBits = (rules: unknown) =>
  adminRules(rules) ? wireOf('ManageAutomations') : SERVER | wireOf('ManageAutomations')
type ManagerFacts = Pick<FactsQ, 'owners' | 'bits' | 'holds' | 'rules' | 'admins'>
export const managesReports = (facts: ManagerFacts, who: string) =>
  facts.owners.has(who) || (permsQ(facts, who) & reportManagerBits(facts.rules)) !== 0
export const managesHooks = (facts: ManagerFacts, who: string) =>
  facts.owners.has(who) || (permsQ(facts, who) & hookManagerBits(facts.rules)) !== 0
export const managesAutomations = (facts: ManagerFacts, who: string) =>
  facts.owners.has(who) || (permsQ(facts, who) & automationManagerBits(facts.rules)) !== 0
const sendGroup = () => wireOf('AddReactions', 'AttachFiles', 'EmbedLinks', 'StartThreads')
const viewGroup = () => wireOf('Connect', 'Speak', 'Video')
const polls = () => wireAt(RULES_POLLS, 'CreatePolls')

// The bits a role or @everyone holds in a copy of the current rules made from a room of the
// rules `from`, so that everyone can do there what they could before. Coming from rules that
// had no bits for them: Send messages brings reactions, files, links and threads; View
// channels brings voice and video; Manage messages brings pins; Manage messages or Manage
// channels brings the slow mode bypass; Manage roles brings giving roles; Kick brings timeouts
// and profile resets; and @everyone may change their server profile. Coming from rules before
// RULES_ADMINS: @everyone may create polls and read history, Kick, Ban or Manage messages brings
// Manage reports, and Manage server brings Manage webhooks and Manage automations.
export const carriedBits = (bits: number, everyone: boolean, from: unknown): number => {
  let out = bits
  if (!atNext(from)) {
    if (everyone) out |= CHANGE_PROFILE
    if (bits & SEND) out |= sendGroup()
    if (bits & VIEW) out |= viewGroup()
    if (bits & MESSAGES) out |= wireOf('PinMessages')
    if (bits & (MESSAGES | CHANNELS)) out |= wireOf('BypassSlowmode')
    if (bits & ROLES) out |= wireOf('AssignRoles')
    if (bits & KICK) out |= TIMEOUT | PROFILES
  }
  if (!adminRules(from)) {
    if (everyone) out |= wireAt(RULES_ADMINS, 'CreatePolls', 'ReadHistory')
    if (bits & (KICK | BAN | MESSAGES)) out |= wireOf('ManageReports')
    if (bits & SERVER) out |= wireOf('ManageWebhooks', 'ManageAutomations')
  }
  return out >>> 0
}

// A channel rule carried the same way: what it allowed or denied of sending and viewing, it
// allows or denies of what they covered; coming from rules before RULES_POLLS, sending covers
// polls.
export const carriedRule = (
  o: { allow: number; deny: number },
  from: unknown
): { allow: number; deny: number } => {
  if (adminRules(from)) return o
  const next = atNext(from)
  const wider = (m: number) =>
    (m |
      (m & SEND ? polls() | (next ? 0 : sendGroup()) : 0) |
      (!next && m & VIEW ? viewGroup() : 0)) >>>
    0
  return { allow: wider(o.allow), deny: wider(o.deny) }
}

// What @everyone may do in a new server: inviting, and viewing and sending with all they cover.
export const everyoneBits = () => carriedBits(INVITE | VIEW | SEND, true, RULES_TEXT_ONLY)

// What a stored content event keeps of the check it passed when it was admitted (`status` C):
// the rules version, in rooms that check what a message holds.
export const checkedUnder = (status: string, rules: number | null): { contentRules?: number } =>
  status === 'C' && rules !== null && textOnlyRules(rules) ? { contentRules: rules } : {}
export function textOnlyChannel(rules: unknown, channel: AclContent | undefined) {
  return textOnlyRules(rules) && (channel?.kind ?? 'text') === 'text' && channel?.text_only === true
}

// Whether the rich embeds (`emb`) of P's messages in channel `ch` show: never in a text-only
// channel, and from rules 5 only while P holds Embed links there. Embeds are read only when
// shown, and admission does not look at them, so peers of every version keep the same events.
export const embedsShow = (F: ChanFacts, P: string, ch: string) =>
  !textOnlyChannel(F.rules, F.channels.get(ch)) &&
  (rulesOf(F.rules) < RULES_NEXT || holdsIn(F, P, ch, 'EmbedLinks'))

export function richMessage(c: Record<string, unknown>) {
  return (
    c.att !== undefined ||
    c.poll !== undefined ||
    (isRecord(c.fwd) && (c.fwd.att !== undefined || c.fwd.poll !== undefined))
  )
}

// Production values (ts in ms).
export const PRODUCTION_LIMITS: Readonly<Agreed> = AGREED

export interface Owner {
  ik: string
  dk?: string
  dcert?: string
  [k: string]: unknown
}

// ACL event content. Each type reads only its own fields; `aclContentOk` checks their
// types, so a field a type reads is either absent or of the type given here.
export interface AclContent {
  [k: string]: unknown
  to: string
  role: string
  pos: number
  bits: number
  bit: number
  on: boolean
  dk: string
  ik: string
  h: string
  code?: string
  seen?: number | Record<string, number>
  keep?: string[]
  pcert?: string
  dcert?: string
  idb?: { ik?: unknown; dcert?: unknown }
  owners?: Owner[]
  everyone_bits?: number
  sigs?: Record<string, unknown>
  wipe?: boolean
  until?: number
  reason?: string
  purge_h?: number
  rules?: number
  from?: { srv: string }
  id?: string
  ch?: string
  subj?: string
  allow?: number
  deny?: number
}

// `a` is the acting identity. A device_revoke that another member relays acts for the
// record's `ik` in facts, k, self-deny and protection: then `a` is that identity and `relay` the
// member whose device `dev` signed it; everything else counts it as the relayer's (admit.ts). A
// relayed primary_rotate is refused: two members could carry one record concurrently, and two
// concurrent rotations are rotation evidence, which only the recovery key may create.
export interface AclEv {
  id: string
  t: string
  a: string
  relay?: string
  dev: string
  seq: number
  ap: string[]
  aprev?: string
  iprev?: string
  ts: number
  c: AclContent
  // Rules 6: the hybrid key of the poster's identity, which signed the event beside its device.
  ikh?: string
}

export type Cls = 'G' | 'D' | 'R' | 'A'

// What admission records for an admitted event.
export interface Rec {
  k: Rank
  cls: Cls
  self: boolean
  exempt: boolean
  depth: number
  epoch: string
  local: EvalResult
  // U(e), by poster: a relayed revocation is in its relayer's
  pool?: string[]
}

// What admission and evaluation read of a replica: its events, their admission records, and the
// limits its server agreed on.
export interface Ctx {
  ev(id: string): AclEv
  rec(id: string): Rec
  readonly lim: Agreed
  // The evaluator's device-local limits (the account's); absent, the registry's.
  readonly local?: EvalLimits
}

// limits.ts `acl` and `cache`: what one device's evaluator keeps and walks.
export type EvalLimits = Pick<Local, 'acl' | 'cache'>

export const evalLimits = (cx: Ctx): EvalLimits => cx.local ?? LOCAL

export const ownersOf = (c: AclContent): string[] => (c.owners ?? []).map(o => o.ik)

export const isFixedT = (t: string) =>
  t === 'genesis' || t === 'device_revoke' || t === 'primary_rotate'
export const isRevocationT = (t: string) => t === 'device_revoke' || t === 'primary_rotate'
export const isWithdrawalT = (t: string) => t === 'uninvite' || t === 'code_revoke'

// Identity ops sit on the identity chain (`iprev`): genesis, device_add, primary_rotate, and a
// join that introduces its device.
export const idOp = (e: AclEv, F: FactsQ | undefined) =>
  e.t === 'genesis' ||
  e.t === 'device_add' ||
  e.t === 'primary_rotate' ||
  (e.t === 'join' && !(F?.devs.get(e.a)?.has(e.dev) ?? false))

export const relayed = (e: AclEv) => e.relay !== undefined && e.relay !== e.a
// The identity whose device signed e: its relayer, or its author.
export const poster = (e: AclEv) => (relayed(e) ? e.relay! : e.a)

// Devices an event introduces: its own device, and a rotation's keep list.
export function introduces(e: AclEv): string[] {
  if (e.t === 'genesis' || e.t === 'join' || e.t === 'device_add') return [e.dev]
  if (e.t === 'primary_rotate') return [e.dev, ...(e.c.keep ?? [])]
  return []
}

export function rankOf(F: FactsQ, R: string): Rank {
  if (R === EVERYONE) return BOT
  return [F.pos.get(R) ?? -1, R]
}
export function rank(F: FactsQ, P: string): Rank {
  if (F.owners.has(P)) return TOP
  if (!F.mem.has(P)) return NEG
  if (F.admins?.get(P)) return ADMIN_RANK
  let r: Rank = BOT
  for (const R of F.holds.get(P) ?? []) if (gt(rankOf(F, R), r)) r = rankOf(F, R)
  return r
}

// An admin of a room (`admin`): the management bits it was given (wire) and whether it may
// manage admins. What admins hold and how they rank are the shared rules' (an admin's roles count
// only for what @everyone may start with); admins rank above every role and never above each
// other.
export interface AdminFact {
  bits: number
  adm: boolean
}
export const ADMIN_POS = Number.MAX_VALUE
export const ADMIN_RANK: Rank = [ADMIN_POS, '']
let mgmt: bigint | null = null
// The management bits: every hosted bit @everyone does not start with.
const managementBits = () =>
  (mgmt ??= registry()
    .filter(b => !b.everyone && b.hosted === 'live')
    .reduce((m, b) => m | b.value, 0n))
// An admin's mask as the shared rules read it; 0 when it carries nothing.
export const adminMaskOf = (a: AdminFact, rules: number) =>
  (fromWire(a.bits, rules) & managementBits()) | (a.adm ? bit('ManageAdmins') : 0n)
// The admin fact an `admin` event gives, or undefined when it gives nothing.
export const adminOfContent = (
  c: Record<string, unknown>,
  rules: number
): AdminFact | undefined => {
  if (c.on !== true) return undefined
  const a = { bits: isMask(c.bits) ? (c.bits as number) : 0, adm: c.adm === true }
  return adminMaskOf(a, rules) === 0n ? undefined : a
}

type PermFacts = Pick<FactsQ, 'owners' | 'bits' | 'holds' | 'admins'> &
  Partial<Pick<FactsQ, 'rules'>>

const rolesOf = (F: PermFacts, P: string) => {
  let m = 0
  for (const R of F.holds.get(P) ?? []) m |= F.bits.get(R) ?? 0
  return m
}
// Who P is as the shared rules read it, with what @everyone holds for them (canonical).
function whoOf(F: PermFacts, P: string, rules: number, everyone: number): [Who, bigint] {
  if (F.owners.has(P)) return [{ kind: 'owner' }, 0n]
  const roles = rolesOf(F, P)
  const admin = F.admins?.get(P)
  if (!admin) return [{ kind: 'member', roles: fromWire(everyone | roles, rules) }, 0n]
  return [
    { kind: 'admin', mask: adminMaskOf(admin, rules), roles: fromWire(roles, rules) },
    fromWire(everyone, rules),
  ]
}

export function permsQ(F: PermFacts, P: string): number {
  if (F.owners.has(P)) return ALL
  const everyone = F.bits.get(EVERYONE) ?? 0
  if (!F.admins?.get(P)) return everyone | rolesOf(F, P)
  const rules = rulesOf(F.rules)
  const [who, ev] = whoOf(F, P, rules, everyone)
  return toWire(serverBits(who, ev, rules), rules, everyone | rolesOf(F, P))
}
export const perms = permsQ

// Monotone authority: resources (what the author holds) are read in Fr,
// obstacles (what it acts against) in Fo. In the admission state both are St(e).
export interface AuthCtx {
  Fr: FactsQ
  Fo: FactsQ
  readonly me: Rank
  rankOf: (R: string) => Rank
  rankT: (T: string) => Rank
  // The room's rules version, and the channels and overwrites of the state the author's
  // resources are read in.
  rules?: number
  chan?: ChanReader
}
// The channels and overwrites of one state.
export interface ChanReader {
  channel: (ch: string) => AclContent | undefined
  overwrite: (ch: string, subj: string) => AclContent | undefined
  // The overwrites of `subj`, each with its channel.
  rows: (subj: string) => [string, AclContent][]
}
const readerOf = (F: Partial<Pick<Facts, 'overwrites' | 'channels'>>): ChanReader => ({
  channel: ch => F.channels?.get(ch),
  overwrite: (ch, subj) => F.overwrites?.get(ch)?.get(subj),
  rows: subj =>
    [...(F.overwrites ?? [])].flatMap(([ch, rows]): [string, AclContent][] => {
      const o = rows.get(subj)
      return o ? [[ch, o]] : []
    }),
})
export const simpleCtx = (F: FactsQ, a: string): AuthCtx => ({
  Fr: F,
  Fo: F,
  rules: (F as Partial<Facts>).rules,
  chan: readerOf(F as Partial<Facts>),
  me: rank(F, a),
  rankOf: R => rankOf(F, R),
  rankT: T => rank(F, T),
})

// The authority of content events through authCore: a redaction of another member's
// message needs Manage messages and a rank above its author, a pin needs Manage messages; any
// other content needs Mem (and Dev). These type names can't be ACL types.
export const CONTENT_REDACT = 'c:redact'
export const CONTENT_PIN = 'c:pin'
export const CONTENT_POLL_STATE = 'c:poll_state'

// A rank as the shared permission rules read it.
export const tiered = (r: Rank): PermRank =>
  r[0] === Infinity
    ? { tier: 'owner' }
    : r[0] === ADMIN_POS
      ? { tier: 'admin' }
      : r[0] === -Infinity
        ? { tier: 'outside' }
        : r[0] === -1 && r[1] === ''
          ? { tier: 'plain' }
          : { tier: 'role', pos: r[0], tie: r[1] }

// Wire bits as the shared rules read them: the mask of the bits these rules know, and the rest.
const split = (wire: number, rules: number) => {
  const mask = fromWire(wire, rules)
  return { mask, rest: wire & ~toWire(mask, rules) }
}
const splits = new Map<number, Map<number, { mask: bigint; rest: number }>>()
const splitOf = (wire: number, rules: number) => {
  let byWire = splits.get(rules)
  if (!byWire) splits.set(rules, (byWire = new Map()))
  let s = byWire.get(wire)
  if (!s) {
    if (byWire.size >= 4096) byWire.clear()
    byWire.set(wire, (s = split(wire, rules)))
  }
  return s
}

// The shared permission rules decide whether a mask holds a bit, whether a rank is above
// another, who moderates whom, who manages a role and who may give or take one. Wire bits they
// do not know are compared bit for bit.
export function authCore(e: AclEv, x: AuthCtx, rules = rulesOf(x.rules)): boolean {
  const a = e.a
  const c = e.c
  const Fr = x.Fr
  const Fo = x.Fo
  const isMem = Fr.mem.has(a)
  const held = () => splitOf(permsQ(Fr, a), rules)
  const has = (b: number) => {
    const mine = held()
    const asked = splitOf(b, rules)
    return hasBit(mine.mask, asked.mask) || (mine.rest & asked.rest) !== 0
  }
  const within = (bits: number) => {
    const mine = held()
    const asked = splitOf(bits, rules)
    return (
      checkBitsEdit(mine.mask, false, 0n, asked.mask) === null && (asked.rest & ~mine.rest) === 0
    )
  }
  const outranks = (r: Rank) => above(tiered(x.me), tiered(r))
  const actor = (): Actor => ({ rank: tiered(x.me), bits: held().mask })
  const at = (r: Rank): Actor => ({ rank: tiered(r), bits: 0n })
  // The author as the shared admin rules read it: Manage admins is an admin's own flag.
  const adminActor = (): Actor => ({
    rank: tiered(x.me),
    bits: held().mask | (Fr.admins?.get(a)?.adm ? bit('ManageAdmins') : 0n),
  })
  const moderates = (need: number, to: string) =>
    mayModerate(actor(), at(x.rankT(to)), fromWire(need, rules), false)
  const manages = (r: Rank) => managesRole(actor(), tiered(r))
  // Whether every overwrite of a live channel that allows something to `role` allows only what
  // the author holds in that channel.
  const allowsWithin = (role: string) => {
    const chan = x.chan ?? readerOf({})
    const live = (ch: string) => {
      const c = chan.channel(ch)
      return c !== undefined && c.gone !== true
    }
    return chan
      .rows(`r:${role}`)
      .every(
        ([ch, o]) =>
          !live(ch) || (fromWire(o.allow ?? 0, rules) & ~maskIn(Fr, chan, a, ch, rules)) === 0n
      )
  }
  const codeLive = (cid: string) => Fr.codeOk.has(cid) && !Fo.codeDead.has(cid)
  switch (e.t) {
    case 'genesis':
      return false
    case 'add':
      return isMem && has(INVITE) && !Fr.ban.has(c.to) && (c.code === undefined || codeLive(c.code))
    case 'uninvite': {
      const ps = Fo.invited.get(c.to) ?? []
      return isMem && ps.every(p => p.a === a || (has(KICK) && outranks(p.k)))
    }
    case 'join':
      return (
        !Fr.ban.has(a) &&
        (Fr.owners.has(a) ||
          (Fr.addsTo.get(a) ?? []).some(
            g => !Fo.consumed.has(g.id) && (g.code === undefined || codeLive(g.code))
          ))
      )
    case 'kick':
      return isMem && !Fr.owners.has(c.to) && moderates(KICK, c.to)
    case 'ban':
      return (
        isMem && !Fr.owners.has(c.to) && moderates(BAN, c.to) && (c.wipe !== true || has(MESSAGES))
      )
    case 'unban':
      return (
        isMem &&
        has(BAN) &&
        (Fr.effBanK.get(c.to) ?? []).every(kb => mayUnban(tiered(x.me), tiered(kb)))
      )
    case 'timeout':
      if (!atNext(Fr.rules)) return isMem
      return isMem && !Fr.owners.has(c.to) && moderates(TIMEOUT, c.to)
    case 'role_create':
      return isMem && manages([c.pos, e.id]) && within(c.bits)
    case 'role_move':
      return isMem && Fr.roles.has(c.role) && manages(x.rankOf(c.role)) && manages([c.pos, c.role])
    case 'role_bits':
      return (
        isMem &&
        (c.role === EVERYONE || Fr.roles.has(c.role)) &&
        manages(x.rankOf(c.role)) &&
        (!c.on || has(c.bit))
      )
    case 'role_del':
      return isMem && Fr.roles.has(c.role) && manages(x.rankOf(c.role))
    case 'assign': {
      if (!isMem || !Fr.roles.has(c.role) || Fr.owners.has(c.to)) return false
      const role = tiered(x.rankOf(c.role))
      const target = at(x.rankT(c.to))
      if (rules < RULES_NEXT) return mayAssign(actor(), role, 0n, true, target, rules)
      // The role's permissions and what its overwrites allow must be within the author's.
      return mayAssign(
        actor(),
        role,
        fromWire(Fr.bits.get(c.role) ?? 0, rules),
        allowsWithin(c.role),
        c.to === a ? undefined : target,
        rules
      )
    }
    case 'revoke':
      return (
        isMem &&
        mayUnassign(actor(), tiered(x.rankOf(c.role)), c.to === a ? undefined : at(x.rankT(c.to)))
      )
    case 'code':
      return isMem && mayCreateInvite(held().mask, 'link', rules)
    case 'code_revoke': {
      const iss = c.code === undefined ? undefined : Fr.codeIssuer.get(c.code)
      return (
        isMem &&
        iss !== undefined &&
        mayRevokeInvite(actor(), at(x.rankT(iss)), iss === a, false, rules)
      )
    }
    case 'settings':
      return isMem && has(SERVER)
    case 'channel':
      return isMem && has(CHANNELS)
    case 'chperm': {
      if (!isMem || !has(CHANNELS)) return false
      const subj = typeof c.subj === 'string' ? c.subj : ''
      const ranked = subj.startsWith('r:')
        ? outranks(x.rankOf(subj.slice(2)))
        : subj.startsWith('u:') && outranks(x.rankT(subj.slice(2)))
      if (!ranked || rules < RULES_NEXT || Fr.owners.has(a)) return ranked
      // The edit may allow, or stop denying, only what its author holds in the channel, and
      // deny a moderation bit only when the author holds it.
      const ch = typeof c.ch === 'string' ? c.ch : ''
      const chan = x.chan ?? readerOf({})
      const row = (o: AclContent | undefined) => {
        const allow = fromWire(o?.allow ?? 0, rules)
        const deny = fromWire(o?.deny ?? 0, rules)
        return allow === 0n && deny === 0n ? undefined : { allow, deny }
      }
      const mine = maskIn(Fr, chan, a, ch, rules)
      return checkOverwriteEdit(mine, false, row(chan.overwrite(ch, subj)), row(c), true) === null
    }
    case 'device_add':
      return isMem && !Fr.revoked.has(e.dev)
    case 'upgrade':
    case 'migrate':
      return isMem && Fr.owners.has(a)
    case 'admin': {
      if (!adminRules(Fr.rules)) return isMem
      if (!isMem || typeof c.to !== 'string' || Fr.owners.has(c.to)) return false
      const old = Fo.admins?.get(c.to)
      const was = old ? adminMaskOf(old, rules) : 0n
      const next = adminOfContent(c, rules)
      if (!next) return c.to === a || mayAdmin('revoke', adminActor(), tiered(x.rankT(c.to)), was)
      const mask = adminMaskOf(next, rules)
      return old
        ? mayAdmin('set', adminActor(), tiered(x.rankT(c.to)), mask, was)
        : mayAdmin('appoint', adminActor(), tiered(x.rankT(c.to)), mask)
    }
    case 'join_mode':
      return isMem && (!adminRules(Fr.rules) || Fr.owners.has(a) || has(SERVER))
    case CONTENT_REDACT: {
      if (!isMem) return false
      if (c.to === a || Fr.owners.has(a)) return true
      const holds =
        rules < RULES_NEXT ? has(MESSAGES) : heldBy(Fr, x.chan, a, c.ch, 'DeleteMessages', rules)
      return holds && outranks(x.rankT(c.to))
    }
    case CONTENT_POLL_STATE:
      if (!isMem) return false
      if (c.to === a && heldBy(Fr, x.chan, a, c.ch, 'SendMessages', rules)) return true
      return rules < RULES_NEXT
        ? has(MESSAGES)
        : heldBy(Fr, x.chan, a, c.ch, 'DeleteMessages', rules)
    case CONTENT_PIN:
      return (
        isMem &&
        (rules < RULES_NEXT ? has(MESSAGES) : heldBy(Fr, x.chan, a, c.ch, 'PinMessages', rules))
      )
    default:
      return isMem
  }
}

// The Authority column in one state (admission: St(e)).
export const authority = (e: AclEv, F: FactsQ): boolean => authCore(e, simpleCtx(F, e.a))

const sameValue = (x: unknown, y: unknown) => {
  if (x === undefined || y === undefined) return x === y
  try {
    return canonical(x) === canonical(y)
  } catch {
    return false
  }
}

// Guards: target-state, cap and no-op checks, enforced at admission only, never a reason to cut.
export function guards(e: AclEv, F: Facts, L: Agreed): boolean {
  if (F.upgraded.length && e.t !== 'leave') return false
  const a = e.a
  const c = e.c
  const holds = (T: string, R: string) => F.holds.get(T)?.has(R) ?? false
  switch (e.t) {
    case 'add':
      return c.to !== a && !F.mem.has(c.to) && !F.pending.has(c.to) && !closedRoom(F)
    case 'uninvite':
      return F.pending.has(c.to)
    case 'join':
      return !F.mem.has(a)
    case 'kick':
      return c.to !== a && F.mem.has(c.to)
    case 'ban':
      return c.to !== a && !F.ban.has(c.to)
    case 'unban':
      return F.ban.has(c.to)
    case 'timeout':
      return !atNext(F.rules) || (c.to !== a && F.mem.has(c.to))
    case 'role_create':
      return c.pos >= 0
    case 'role_move':
      return c.pos >= 0 && c.pos !== F.pos.get(c.role)
    case 'role_bits': {
      const cur = ((F.bits.get(c.role) ?? 0) & c.bit) !== 0
      return c.on ? !cur : cur
    }
    case 'role_del':
      return c.role !== EVERYONE && mayLift(F, a, c.role)
    case 'assign':
      return c.to !== a && F.mem.has(c.to) && !holds(c.to, c.role)
    case 'revoke':
      // Taking away a role that a live channel's overwrites restrict widens access there:
      // owners and ManageChannels only, oneself included (the model has no chperm).
      // Deleting it takes it from everyone, so the same holds there.
      return holds(c.to, c.role) && mayLift(F, a, c.role)
    case 'code':
      return typeof c.h === 'string' && !closedRoom(F)
    case 'admin': {
      if (!adminRules(F.rules)) return true
      const next = adminOfContent(c, rulesOf(F.rules))
      if (!next) return F.admins.has(c.to)
      const old = F.admins.get(c.to)
      return (
        c.to !== a &&
        F.mem.has(c.to) &&
        !F.owners.has(c.to) &&
        (old === undefined || old.bits !== next.bits || old.adm !== next.adm)
      )
    }
    case 'code_revoke':
      return c.code !== undefined && F.codes.has(c.code)
    case 'profile':
      return !sameValue(F.profile.get(a), c)
    case 'settings':
      return !sameValue(F.setting, c)
    case 'channel': {
      if (typeof c.id !== 'string') return false
      const cur = F.channels.get(c.id)
      if (c.gone === true || (cur !== undefined && cur.gone !== true)) return true
      let live = 0
      for (const x of F.channels.values()) if (x.gone !== true) live++
      return live < L.channels
    }
    case 'chperm': {
      if (typeof c.ch !== 'string' || typeof c.subj !== 'string') return false
      const ov = F.overwrites.get(c.ch)
      return ov === undefined || ov.has(c.subj) || ov.size < L.overwrites
    }
    case 'device_add': {
      const d = F.devs.get(a)
      return !(d?.has(e.dev) ?? false) && (d?.size ?? 0) < L.devCap
    }
    case 'device_revoke':
      return (
        c.ik === a &&
        (!relayed(e) || F.mem.has(e.relay!)) &&
        (F.devs.get(a)?.has(c.dk) ?? false) &&
        c.dk !== e.dev
      )
    case 'primary_rotate': {
      const d = F.devs.get(a)
      const keep: unknown = c.keep ?? []
      return (
        c.ik === a &&
        !relayed(e) &&
        Array.isArray(keep) &&
        keep.every(v => typeof v === 'string' && (d?.has(v) ?? false) && v !== e.dev) &&
        new Set([...keep, e.dev]).size <= L.devCap
      )
    }
    case 'upgrade': {
      // A countersignature of each other owner, in the form of the room's rules (event_v2.ts).
      const sigs: Record<string, unknown> = c.sigs ?? {}
      return [...F.owners]
        .filter(o => o !== a)
        .every(o => (quantumRules(F.rules) ? isRecord(sigs[o]) : typeof sigs[o] === 'string'))
    }
    case 'migrate':
      return F.from !== undefined
    default:
      return true
  }
}

// Whether a room of rules that read it is closed: its join mode takes in nobody new.
const closedRoom = (F: Pick<Facts, 'rules' | 'joinMode'>) =>
  adminRules(F.rules) && F.joinMode?.mode === 'closed'

// Whether an `admin` event of a room of rules that read it takes something from its target: it
// ends their admin, or its mask leaves out part of the one they hold.
const lowersAdmin = (e: AclEv, F: FactsQ) => {
  const rules = rulesOf(F.rules)
  const old = F.admins?.get(e.c.to)
  const next = adminOfContent(e.c, rules)
  if (!next) return true
  return old !== undefined && (adminMaskOf(old, rules) & ~adminMaskOf(next, rules)) !== 0n
}

// Whether role `R` has an overwrite in a live channel with a deny, or an allow short of
// ViewChannel and SendMessages: the rows that hold its holders back there.
export const restricts = (F: Pick<Facts, 'overwrites' | 'channels'>, R: string) => {
  for (const [ch, ov] of F.overwrites) {
    const o = ov.get(`r:${R}`)
    const c = F.channels.get(ch)
    if (!o || !c || c.gone === true) continue
    const allow = o.allow ?? 0
    if ((o.deny ?? 0) !== 0 || (allow !== 0 && (allow & (VIEW | SEND)) !== (VIEW | SEND)))
      return true
  }
  return false
}

const mayLift = (F: Facts, a: string, R: string) =>
  !restricts(F, R) || F.owners.has(a) || (permsQ(F, a) & CHANNELS) !== 0

// What channel permissions read (the page reads them from its summary too).
export type ChanFacts = Pick<FactsQ, 'owners' | 'bits' | 'holds' | 'admins'> &
  Pick<Facts, 'overwrites' | 'channels' | 'rules'>

// P's canonical mask in channel `ch` under `rules`.
function maskIn(
  F: PermFacts,
  chan: ChanReader,
  P: string,
  ch: string,
  rules: number,
  timedOut = false,
  everyone = F.bits.get(EVERYONE) ?? 0
): bigint {
  const c = chan.channel(ch)
  const [who, ev] = whoOf(F, P, rules, everyone)
  return channelMaskOf(
    who,
    ev,
    {
      everyone: chan.overwrite(ch, `r:${EVERYONE}`),
      roles: [...(F.holds.get(P) ?? [])].flatMap(R => chan.overwrite(ch, `r:${R}`) ?? []),
      member: chan.overwrite(ch, `u:${P}`),
    },
    { restrictView: c?.restrict_view === true, restrictSend: c?.restrict_send === true },
    rules,
    timedOut
  )
}

type WireRow = { allow?: number; deny?: number } | undefined
type Rows = { everyone: WireRow; roles: WireRow[]; member: WireRow }
type Place = { restrictView: boolean; restrictSend: boolean }

const channelMaskOf = (
  who: Who,
  everyone: bigint,
  rows: Rows,
  place: Place,
  rules: number,
  timedOut: boolean
) => {
  const row = (o: WireRow) =>
    o && { allow: fromWire(o.allow ?? 0, rules), deny: fromWire(o.deny ?? 0, rules) }
  return channelMask(
    who,
    everyone,
    {
      everyone: row(rows.everyone),
      restrictView: place.restrictView,
      restrictSend: place.restrictSend,
      roles: rows.roles.flatMap(o => row(o) ?? []),
      member: row(rows.member),
    },
    rules,
    timedOut
  )
}

// What a member holding `bits` (wire; an owner holds every bit) has in a channel or category
// under its rules for @everyone, the member's roles and the member (wire rows), as admission
// reads it and as the editors check a rule change before it is made. `timedOut`: the member is
// timed out, which rules that read timeouts leave with what a timeout keeps.
export const maskUnder = (
  bits: number,
  owner: boolean,
  rows: Rows,
  place: Place,
  rules: number,
  timedOut = false
): bigint =>
  channelMaskOf(
    owner ? { kind: 'owner' } : { kind: 'member', roles: fromWire(bits, rules) },
    0n,
    rows,
    place,
    rules,
    timedOut
  )

// Whether P holds the permission `name` of the shared rules in channel `ch`.
const heldBy = (
  F: PermFacts,
  chan: ChanReader | undefined,
  P: string,
  ch: unknown,
  name: string,
  rules: number,
  timedOut = false
) =>
  hasBit(
    maskIn(F, chan ?? readerOf({}), P, typeof ch === 'string' ? ch : '', rules, timedOut),
    bit(name)
  )
export const holdsIn = (
  F: ChanFacts,
  P: string,
  ch: string,
  name: string,
  rules = rulesOf(F.rules),
  timedOut = false
) => heldBy(F, readerOf(F), P, ch, name, rules, timedOut)

// What content of P in channel `ch` relies on besides sending. Up to rules 4, Manage messages
// pins and deletes, and with Manage channels it leaves slow mode out; from rules 5 each has its
// own permission in the channel.
export const mayPin = (F: ChanFacts, P: string, ch: string, rules = rulesOf(F.rules)) =>
  rules < RULES_NEXT ? (permsQ(F, P) & MESSAGES) !== 0 : holdsIn(F, P, ch, 'PinMessages', rules)
// Deleting someone else's message is acting: `timedOut` says whether P is timed out then, which
// leaves P what a timeout keeps, as on a hosted server.
export const mayDelete = (
  F: ChanFacts,
  P: string,
  ch: string,
  timedOut: boolean,
  rules = rulesOf(F.rules)
) =>
  rules < RULES_NEXT
    ? (permsQ(F, P) & MESSAGES) !== 0
    : holdsIn(F, P, ch, 'DeleteMessages', rules, timedOut)
export const mayMentionEveryone = (
  F: ChanFacts,
  P: string,
  ch: string,
  rules = rulesOf(F.rules)
) =>
  rules < RULES_NEXT ? (permsQ(F, P) & MENTION) !== 0 : holdsIn(F, P, ch, 'MentionEveryone', rules)
export const skipsSlowMode = (F: ChanFacts, P: string, ch: string, rules = rulesOf(F.rules)) =>
  rules < RULES_NEXT
    ? (channelPerms(F, P, ch, rules) & (CHANNELS | MESSAGES)) !== 0
    : holdsIn(F, P, ch, 'BypassSlowmode', rules)

// What a content event of kind `t` with content `c` (null: held without it) needs its author
// to hold in its channel from rules 5 on: a reaction Add reactions (taking one back only View),
// a deletion View (whose message it may take is authCore's), a pin Pin messages and Send
// messages, a message with files Attach files with Send messages, anything else Send messages.
// The answer names the first one missing, or null. `timedOut`: its author is timed out at its
// time, and holds only what a timeout keeps.
export function contentLack(
  F: ChanFacts,
  P: string,
  ch: string,
  t: string,
  c: Record<string, unknown> | null,
  rules = rulesOf(F.rules),
  timedOut = false
): 'send' | 'react' | 'pin' | 'attach' | 'poll' | null {
  const holds = (name: string) => holdsIn(F, P, ch, name, rules, timedOut)
  if (t === 'react') {
    if (c !== null && c.on === true) return holds('AddReactions') ? null : 'react'
    return holds('ViewChannels') ? null : 'react'
  }
  if (t === 'redact') return holds('ViewChannels') ? null : 'send'
  if (!holds('SendMessages')) return 'send'
  if (t === 'pin') return holds('PinMessages') ? null : 'pin'
  if (rules >= RULES_POLLS && t === 'msg' && c?.poll !== undefined && !holds('CreatePolls'))
    return 'poll'
  const files = c !== null && (c.att !== undefined || (isRecord(c.fwd) && c.fwd.att !== undefined))
  return t === 'msg' && files && !holds('AttachFiles') ? 'attach' : null
}

// P's permissions in channel `ch`, in Discord order: P's permissions, the @everyone overwrite,
// the channel's restrictions (restrict_view and restrict_send clear ViewChannel and SendMessages
// from that baseline), the denies then the allows of P's roles' overwrites, and P's own
// overwrite. Below rules 5, owners and holders of Manage channels have every bit. From rules 5,
// Manage channels passes the base bits, owners keep their moderation bits, and nobody holds
// anything without ViewChannel.
export function channelPerms(
  F: ChanFacts,
  P: string,
  ch: string,
  rules = rulesOf(F.rules),
  timedOut = false
): number {
  const mask = maskIn(F, readerOf(F), P, ch, rules, timedOut)
  const every = rules < RULES_NEXT && (F.owners.has(P) || (permsQ(F, P) & CHANNELS) !== 0)
  return every ? ALL : toWire(mask, rules)
}
// Whether P is sent everything of channel `ch`, also what was said before they joined. Up to
// rules 5 the room's history setting decides for everyone (`joined`: nobody is). From
// RULES_HISTORY on it is Read history in the channel, which @everyone holds only while the
// setting is shared; a role or an overwrite gives it back.
export function readsHistory(
  F: ChanFacts,
  P: string,
  ch: string,
  joined: boolean,
  rules = rulesOf(F.rules)
): boolean {
  if (rules < RULES_HISTORY) return !joined
  if (F.owners.has(P)) return true
  const history = toWire(bit('ReadHistory'), rules)
  const everyone = (F.bits.get(EVERYONE) ?? 0) & (joined ? ~history : ALL)
  const mask = maskIn(F, readerOf(F), P, ch, rules, false, everyone)
  return (toWire(mask, rules) & history) !== 0
}
// Whether P is sent everything of every live channel.
export const readsAllHistory = (
  F: ChanFacts,
  P: string,
  joined: boolean,
  rules = rulesOf(F.rules)
) =>
  rules < RULES_HISTORY
    ? !joined
    : [...F.channels].every(([id, c]) => c.gone === true || readsHistory(F, P, id, joined, rules))
export const canView = (F: ChanFacts, P: string, ch: string, rules = rulesOf(F.rules)) =>
  (channelPerms(F, P, ch, rules) & VIEW) !== 0
// Whether everyone in the server sees channel `ch`: a member without roles may view it (no key
// is the empty string), and no overwrite denies ViewChannel to anyone.
export const everyoneSees = (F: ChanFacts, ch: string) =>
  canView(F, '', ch) &&
  ![...(F.overwrites.get(ch)?.values() ?? [])].some(o => ((o.deny ?? 0) & VIEW) !== 0)
// What someone outside the server is shown of channel `ch` through a bridge: what a member
// without roles holds there (@everyone, its overwrite and the channel's restrictions; never a
// role's or a member's overwrite).
export const visitorSees = (F: ChanFacts, ch: string) => canView(F, '', ch)
// Whether a guest may send in channel `ch`: a member without roles may.
export const visitorSends = (F: ChanFacts, ch: string) => canSend(F, '', ch)
// Whether a guest may join voice channel `ch` (a member without roles may view it and, from
// RULES_NEXT, connect there), and whether its audio counts there (Speak from RULES_NEXT).
export const visitorVoice = (F: ChanFacts, ch: string) => {
  const rules = rulesOf(F.rules)
  const view = canView(F, '', ch, rules)
  if (rules < RULES_NEXT) return { connect: view, speak: view }
  return {
    connect: view && holdsIn(F, '', ch, 'Connect', rules),
    speak: view && holdsIn(F, '', ch, 'Speak', rules),
  }
}
// Whether a visitor is shown what was said in `ch` before they came.
export const visitorReadsHistory = (F: ChanFacts, ch: string, joined: boolean) =>
  readsHistory(F, '', ch, joined)
// Sending needs ViewChannel and SendMessages.
export const canSend = (F: ChanFacts, P: string, ch: string, rules = rulesOf(F.rules)) =>
  (channelPerms(F, P, ch, rules) & (VIEW | SEND)) === (VIEW | SEND)

// The signing device is live for its identity (a relayer's, for a relayed record); join,
// device_add and primary_rotate establish their own device.
export function deviceOk(e: AclEv, F: FactsQ): boolean {
  if (relayed(e)) return F.devs.get(e.relay!)?.has(e.dev) ?? false
  if (e.t === 'join' || e.t === 'device_add' || e.t === 'primary_rotate')
    return !F.revoked.has(e.dev)
  return F.devs.get(e.a)?.has(e.dev) ?? false
}
export const authorizeFull = (e: AclEv, F: FactsQ) => deviceOk(e, F) && authority(e, F)

export const admissible = (e: AclEv, F: Facts, L: Agreed) => authorizeFull(e, F) && guards(e, F, L)

// Whether a holder of the wire permissions `wire` at rank `me` manages a role at rank `role`.
export const managesAt = (wire: number, me: Rank, role: Rank, rules: number) =>
  managesRole({ rank: tiered(me), bits: fromWire(wire, rules) }, tiered(role))

// Whether `a` outranks `b` in state F.
export const outranksIn = (F: FactsQ, a: string, b: string) =>
  above(tiered(rank(F, a)), tiered(rank(F, b)))

// role_meta has no case in authCore, guards or
// classify: it is admitted, cut and live by the generic rule, as a client that doesn't know the
// type reads it, so every version holds the same events and agrees on their liveness. Its
// Authority is read only inside RoleMeta(R): a write counts when it is well formed and its
// author, in St(w), has Manage roles, Role(R) holds and the author outranks R.
export const roleMetaOk = (e: AclEv, St: FactsQ) =>
  typeof e.c.role === 'string' &&
  (e.c.name === undefined || typeof e.c.name === 'string') &&
  (e.c.color === undefined ||
    (isInt(e.c.color, -Infinity) &&
      (e.c.color as number) >= 0 &&
      (e.c.color as number) <= 0xffffff)) &&
  St.roles.has(e.c.role) &&
  (St.owners.has(e.a) ||
    (St.mem.has(e.a) &&
      managesAt(
        permsQ(St, e.a),
        rank(St, e.a),
        rankOf(St, e.c.role),
        rulesOf((St as Partial<Facts>).rules)
      )))

// profile_mode is a register on the role_meta pattern: admitted, cut and live by the generic
// rule, with its Authority read only at display. A write counts when its mode is one of the
// three and its author, in St(w), is an owner or holds Manage server. A malformed one is not
// read.
export const profileModeOk = (e: AclEv, St: FactsQ) =>
  (e.c.mode === 'all' || e.c.mode === 'no_names' || e.c.mode === 'off') &&
  (St.owners.has(e.a) || (St.mem.has(e.a) && (permsQ(St, e.a) & SERVER) !== 0))

// profile_reset is a register on the role_meta pattern, keyed by the member it names (`to`):
// admitted, cut and live by the generic rule, with its Authority read only at display. A write
// counts when it names a member other than its author who is not an owner, and its author, in
// St(w), is an owner or holds `bit` (resetBit) and outranks that member. Its parts and lock end
// are read where it is shown; a malformed one is not read.
export const profileResetOk = (e: AclEv, St: FactsQ, bit: number) =>
  typeof e.c.to === 'string' &&
  e.c.to !== e.a &&
  St.mem.has(e.c.to) &&
  !St.owners.has(e.c.to) &&
  (St.owners.has(e.a) ||
    (St.mem.has(e.a) && (permsQ(St, e.a) & bit) !== 0 && outranksIn(St, e.a, e.c.to)))

// about (the server's description and icon) is a register on the role_meta pattern: admitted,
// cut and live by the generic rule, with its Authority read only at display. A write counts when
// its author, in St(w), is an owner or holds Manage server. Its fields are read one by one at
// display, a malformed one as unset.
export const aboutOk = (e: AclEv, St: FactsQ) =>
  St.owners.has(e.a) || (St.mem.has(e.a) && (permsQ(St, e.a) & SERVER) !== 0)

// member_list (who sees the member list) is a register on the role_meta pattern: admitted, cut
// and live by the generic rule, with its Authority read only at display. A write counts when its
// author, in St(w), is an owner or holds Manage server. Its fields are read one by one at
// display, a malformed one as unset.
export const memberListOk = aboutOk

// colors (the banner and name colors of the header) is a register on the role_meta pattern:
// admitted, cut and live by the generic rule, with its Authority read only at display. A write
// counts when its author, in St(w), is an owner or holds Manage server. Each color is read on its
// own at display, a malformed one as unset.
export const colorsOk = aboutOk

// features (the room's feature choices, `{ sw: { [key]: boolean } }`) is a register on the
// role_meta pattern: admitted, cut and live by the generic rule, with its Authority read only at
// display. A write counts when its author, in St(w), is an owner or holds Manage server and its
// `sw` is well formed (`switchMap`); a malformed one is not read and strikes nobody.
export const featuresOk = aboutOk

// join_mode (how people join, with the room's password) is a register on the role_meta pattern:
// admitted, cut and live by the generic rule, with its Authority read only at display. A write
// counts when its author, in St(w), is an owner or holds Manage server. Each field is read on its
// own at display, a malformed one as the default.
export const joinModeOk = aboutOk

// joins (invites paused, until when) is a register on the role_meta pattern: admitted, cut and
// live by the generic rule, with its Authority read only at display. A write counts when its
// author, in St(w), is an owner or holds Manage server. Read at display, a malformed one as not
// paused.
export const joinsOk = aboutOk

// files (how long the room keeps its files) is a register on the role_meta pattern: admitted,
// cut and live by the generic rule, with its Authority read only at display. A write counts when
// its author, in St(w), is an owner or holds Manage server. Read at display, a malformed one as
// kept until removed.
export const filesOk = aboutOk

// auto_state (whether the room's automations are paused) is a register on the role_meta pattern:
// admitted, cut and live by the generic rule, with its Authority read only at display. A write
// counts when its author, in St(w), may manage automations. Read at display, a malformed one as
// not paused.
export const autoStateOk = (e: AclEv, St: FactsQ) =>
  St.owners.has(e.a) || (St.mem.has(e.a) && managesAutomations(St, e.a))

// visitors (the bridges a room is published through, and what visitors may do there) is a
// register on the role_meta pattern: admitted, cut and live by the generic rule, with its
// Authority read only at display. A write counts when its author, in St(w), is an owner or holds
// Manage server. Its fields are read one by one at display, a malformed one as unset.
export const visitorsOk = aboutOk

// frame (a channel a page outside the room may show through a bridge, one register per frame id)
// follows the same pattern. A write counts when its author, in St(w), is an owner or holds
// Manage server. A malformed one is not read.
export const frameOk = aboutOk

// guest_mod (moderation of one guest of the room, one register per guest id) follows the same
// pattern. A write counts when its author, in St(w), is an owner or holds Timeout members or
// Kick; its pause and mute count with Timeout members, its voice ban with Kick.
export const guestModBits = (e: AclEv, St: FactsQ) =>
  St.owners.has(e.a) ? TIMEOUT | KICK : St.mem.has(e.a) ? permsQ(St, e.a) & (TIMEOUT | KICK) : 0
export const guestModOk = (e: AclEv, St: FactsQ) => guestModBits(e, St) !== 0

const SHORT_ID_MAX = 64
const shortId = (x: unknown): x is string =>
  typeof x === 'string' && x !== '' && x.length <= SHORT_ID_MAX

// category ({id, name, pos, style?, gone?}, one register per id), chcat ({ch, cat, sync}, one
// per channel) and chsep ({id, label, pos, style?, cat?, gone?}, a separator of the channel
// list, one register per id) are registers like role_meta: no case in authCore, guards or
// classify. A write counts when it is well formed and its author, in St(w), is an owner or a
// member who holds Manage channels. A separator's place may be any finite number (between two
// others); its style and category are read where it is shown, a malformed one as unset.
export const channelMetaOk = (e: AclEv, St: FactsQ) => {
  const c = e.c
  const shaped =
    e.t === 'category'
      ? shortId(c.id) &&
        (c.gone === true || (typeof c.name === 'string' && isInt(c.pos, -Infinity)))
      : e.t === 'chsep'
        ? shortId(c.id) &&
          (c.gone === true ||
            (typeof c.label === 'string' && typeof c.pos === 'number' && Number.isFinite(c.pos)))
        : e.t === 'chfeatures'
          ? shortId(c.ch)
          : e.t === 'intake' || e.t === 'annc'
            ? shortId(c.ch) && (e.t === 'intake' ? validIntake(c) : validAnnouncement(c))
            : e.t === 'chcat' &&
              shortId(c.ch) &&
              (c.cat === null || shortId(c.cat)) &&
              typeof c.sync === 'boolean'
  return shaped && (St.owners.has(e.a) || (St.mem.has(e.a) && (permsQ(St, e.a) & CHANNELS) !== 0))
}

// store is admitted, cut and live by the generic rule, like role_meta. Its Authority is read only
// inside Store: a write counts when `on` is a boolean, `earlier` is absent or a boolean, and its
// author, in St(w), is an owner or a member with Manage server.
export const storeOk = (e: AclEv, St: FactsQ) =>
  typeof e.c.on === 'boolean' &&
  (e.c.earlier === undefined || typeof e.c.earlier === 'boolean') &&
  (St.owners.has(e.a) || (St.mem.has(e.a) && (permsQ(St, e.a) & SERVER) !== 0))

export function classify(e: AclEv, F: FactsQ): { cls: Cls; self: boolean } {
  switch (e.t) {
    case 'kick':
    case 'ban':
    case 'role_del':
    case 'uninvite':
    case 'code_revoke':
      return { cls: 'D', self: false }
    case 'leave':
    case 'device_revoke':
    case 'primary_rotate':
      return { cls: 'D', self: true }
    case 'revoke':
      return { cls: 'D', self: e.c.to === e.a }
    case 'role_move':
      return { cls: e.c.pos < (F.pos.get(e.c.role) ?? -1) ? 'D' : 'G', self: false }
    case 'role_bits':
      return { cls: e.c.on ? 'G' : 'D', self: false }
    case 'timeout':
      return { cls: !atNext(F.rules) ? 'A' : timeoutEnds(e) ? 'G' : 'D', self: false }
    case 'admin':
      if (!adminRules(F.rules)) return { cls: 'A', self: false }
      return lowersAdmin(e, F) ? { cls: 'D', self: e.c.to === e.a } : { cls: 'G', self: false }
    case 'profile':
    case 'settings':
    case 'channel':
    case 'chperm':
      return { cls: 'R', self: false }
    case 'genesis':
    case 'add':
    case 'join':
    case 'unban':
    case 'role_create':
    case 'assign':
    case 'code':
    case 'device_add':
    case 'migrate':
      return { cls: 'G', self: false }
    default:
      return { cls: 'A', self: false }
  }
}

// What a deny acts on, for protection. `who` is the principal whose rank protects it.
export function target(
  e: AclEv,
  F: FactsQ
): { kind: 'member' | 'role' | 'self' | 'none'; who: string } {
  switch (e.t) {
    case 'kick':
    case 'ban':
    case 'uninvite':
      return { kind: 'member', who: e.c.to }
    case 'timeout':
      return atNext(F.rules) && typeof e.c.to === 'string'
        ? { kind: 'member', who: e.c.to }
        : { kind: 'self', who: e.a }
    case 'revoke':
      return e.c.to === e.a ? { kind: 'self', who: e.a } : { kind: 'member', who: e.c.to }
    case 'admin':
      return adminRules(F.rules) && typeof e.c.to === 'string' && e.c.to !== e.a
        ? { kind: 'member', who: e.c.to }
        : { kind: 'self', who: e.a }
    case 'role_move':
    case 'role_bits':
    case 'role_del':
      return { kind: 'role', who: e.c.role }
    case 'code_revoke': {
      const iss = e.c.code === undefined ? undefined : F.codeIssuer.get(e.c.code)
      return !iss || iss === e.a ? { kind: 'none', who: '' } : { kind: 'member', who: iss }
    }
    default:
      return { kind: 'self', who: e.a }
  }
}

export function protectedP(F: FactsQ, P: string, k: Rank) {
  return F.owners.has(P) || gt(rank(F, P), k)
}

// Whether a deny's target is protected at stratum kk in V_d. A target that was not
// a member in St(d) and joined concurrently is protected already at equal rank.
export function protectedTarget(e: AclEv, St: FactsQ, V: FactsQ, kk: Rank) {
  const tg = target(e, St)
  if (tg.kind === 'member') {
    if (V.owners.has(tg.who)) return true
    if (!St.mem.has(tg.who)) return cmp(rank(V, tg.who), kk) >= 0
    return gt(rank(V, tg.who), kk)
  }
  if (tg.kind === 'role') return gt(rankOf(V, tg.who), kk)
  return false
}

// exposed(p, γ): p's author is not protected against cause γ at stratum kk, read in V_γ.
export function exposedTo(p: AclEv, g: AclEv, gRec: Rec, V: FactsQ, kk: Rank): boolean {
  const P = p.a
  if (V.owners.has(P)) return false
  const r = rank(V, P)
  if (isRevocationT(g.t)) return !gt(r, kk)
  if (p.t === 'join') {
    if (isWithdrawalT(g.t) && !(permsQ(gRec.local.facts, g.a) & KICK)) return false
    return cmp(r, kk) < 0
  }
  return !gt(r, kk)
}

// ----- content schemas of the ACL types (malformed known fields are refused with a strike) -----

const isStr = (x: unknown) => typeof x === 'string'
const isBit = (x: unknown) =>
  isInt(x, -Infinity) &&
  (x as number) > 0 &&
  (x as number) <= 2 ** 30 &&
  ((x as number) & ((x as number) - 1)) === 0
const isMask = (x: unknown) => isInt(x, -Infinity) && (x as number) >= 0 && (x as number) <= ALL
const isSeenMap = (x: unknown) =>
  isRecord(x) && Object.values(x).every(v => isInt(v, -Infinity) && (v as number) >= -1)
const isStrList = (x: unknown) => Array.isArray(x) && x.every(isStr)

type Kind = 'str' | 'int' | 'bool' | 'bit' | 'mask' | 'seen' | 'strs' | 'rec'
const KINDS: Record<Kind, (x: unknown) => boolean> = {
  str: isStr,
  int: (x: unknown) => isInt(x, -Infinity),
  bool: x => typeof x === 'boolean',
  bit: isBit,
  mask: isMask,
  seen: isSeenMap,
  strs: isStrList,
  rec: isRecord,
}

const SCHEMA: Record<string, Record<string, Kind>> = {
  add: { to: 'str', code: 'str' },
  uninvite: { to: 'str' },
  kick: { to: 'str', seen: 'seen' },
  ban: { to: 'str', seen: 'seen', wipe: 'bool' },
  unban: { to: 'str' },
  join: { idb: 'rec' },
  leave: { seen: 'seen' },
  role_create: { pos: 'int', bits: 'mask' },
  role_move: { role: 'str', pos: 'int' },
  role_bits: { role: 'str', bit: 'bit', on: 'bool' },
  role_del: { role: 'str' },
  assign: { to: 'str', role: 'str' },
  revoke: { to: 'str', role: 'str', seen: 'seen' },
  code_revoke: { code: 'str' },
  device_add: { dcert: 'str' },
  device_revoke: { ik: 'str', dk: 'str' },
  primary_rotate: { ik: 'str', seen: 'seen', pcert: 'str' },
  upgrade: { sigs: 'rec' },
  channel: { id: 'str' },
  chperm: { ch: 'str', subj: 'str', allow: 'mask', deny: 'mask' },
  proof: { x: 'rec', y: 'rec' },
}
// Read from RULES_NEXT on; rooms on earlier rules keep the type unread.
const NEXT_SCHEMA: Record<string, Record<string, Kind>> = {
  timeout: { to: 'str', until: 'int', reason: 'str' },
}
const NEXT_REQUIRED: Record<string, string[]> = {
  timeout: ['to', 'until'],
}
// Read from RULES_ADMINS on.
const ADMIN_SCHEMA: Record<string, Record<string, Kind>> = {
  admin: { to: 'str', on: 'bool', bits: 'mask', adm: 'bool' },
}
const ADMIN_REQUIRED: Record<string, string[]> = {
  admin: ['to', 'on'],
}
const REQUIRED: Record<string, string[]> = {
  add: ['to'],
  uninvite: ['to'],
  kick: ['to'],
  ban: ['to'],
  unban: ['to'],
  role_create: ['pos', 'bits'],
  role_move: ['role', 'pos'],
  role_bits: ['role', 'bit', 'on'],
  role_del: ['role'],
  assign: ['to', 'role'],
  revoke: ['to', 'role'],
  code_revoke: ['code'],
  device_revoke: ['ik', 'dk'],
  primary_rotate: ['ik'],
  channel: ['id'],
  chperm: ['ch', 'subj'],
  proof: ['x', 'y'],
}

export const BAN_REASON_MAX = 300
export const BAN_PURGE_H_MAX = 168
// Whether a room of these rules reads the end, reason and wipe window of a ban.
export const timedBans = atNext

const reasonFits = (x: unknown) =>
  x === undefined || (isStr(x) && [...(x as string)].length <= BAN_REASON_MAX)

// The fields a ban carries from RULES_NEXT on, each with its type and range.
const banFieldsOk = (c: Record<string, unknown>) =>
  (c.until === undefined || (isInt(c.until, -Infinity) && (c.until as number) > 0)) &&
  reasonFits(c.reason) &&
  (c.purge_h === undefined ||
    (isInt(c.purge_h, -Infinity) &&
      (c.purge_h as number) >= 0 &&
      (c.purge_h as number) <= BAN_PURGE_H_MAX))

export interface BanTerms {
  // When the ban ends (ms), null for a ban without an end.
  until: number | null
  reason: string | null
  // The hours before the ban its `wipe` reaches back, null for everything.
  purgeH: number | null
}

// The reason a ban gives, read at display in rooms of every rules.
const reasonOf = (c: Record<string, unknown>) =>
  isStr(c.reason) && c.reason !== ''
    ? [...(c.reason as string)].slice(0, BAN_REASON_MAX).join('')
    : null

// What a ban says about its end, reason and wipe window, read at display. Rooms on earlier rules
// keep the end and the window unread: a ban there has no end and its wipe hides everything. An
// end at or before the ban's own time is a ban that is already over and waits for its unban.
export function banTerms(rules: unknown, e: { ts: number; c: Record<string, unknown> }): BanTerms {
  const reason = reasonOf(e.c)
  if (!atNext(rules) || !banFieldsOk(e.c)) return { until: null, reason, purgeH: null }
  return {
    until: (e.c.until as number | undefined) ?? null,
    reason,
    purgeH: (e.c.purge_h as number | undefined) ?? null,
  }
}

// Whether a timed ban's end has passed at `now`, in a room that reads it.
export const banOver = (rules: unknown, c: Record<string, unknown>, now: number) =>
  atNext(rules) && isInt(c.until, -Infinity) && (c.until as number) <= now

// When the standing bans of one member end: the latest end, with who made that ban and its
// reason. Null when there is none or any of them has no end.
export function banEnd(
  bans: (BanTerms & { by: string })[]
): { until: number; by: string; reason: string | null } | null {
  let last: { until: number; by: string; reason: string | null } | null = null
  for (const b of bans) {
    if (b.until === null) return null
    if (!last || b.until > last.until) last = { until: b.until, by: b.by, reason: b.reason }
  }
  return last
}

// The reason shown with the standing bans of one member: that of the ban that ends last, or,
// while one of them has no end, that of the newest.
export function banReason(bans: (BanTerms & { by: string; ts: number })[]): string | null {
  const end = banEnd(bans)
  if (end) return end.reason
  let last: (BanTerms & { ts: number }) | null = null
  for (const b of bans) if (!last || b.ts > last.ts) last = b
  return last?.reason ?? null
}

// Whether a wiping ban hides a message its target sent at `ts` (with no `ts`: any message).
// Once an unban lifted it, only a wipe window of the rules that read it keeps hiding the messages
// it reached up to the ban; any other wipe shows them again.
export function banWipes(
  rules: unknown,
  ban: { ts: number; c: Record<string, unknown> },
  ts: number | undefined,
  lifted = false
) {
  const { purgeH } = banTerms(rules, ban)
  const from = purgeH === null ? -Infinity : ban.ts - purgeH * 3_600_000
  if (lifted) return purgeH !== null && (ts === undefined || (ts >= from && ts <= ban.ts))
  return ts === undefined || ts >= from
}

// The longest a timeout lasts from its own time: 28 days, as on hosted servers.
export const TIMEOUT_MAX_MS = 28 * 86_400_000
// When a timeout ends: its `until`, at most 28 days after its own time.
export const timeoutEnd = (e: { ts: number; c: Record<string, unknown> }) =>
  Math.min(e.c.until as number, e.ts + TIMEOUT_MAX_MS)
// Whether a room of these rules reads timeouts.
export const timeouts = atNext
// A timeout whose end is at or before its own time ends the member's timeout.
export const timeoutEnds = (e: { ts: number; c: Record<string, unknown> }) =>
  !isInt(e.c.until, -Infinity) || (e.c.until as number) <= e.ts
// An event of type `t` that ends a member's timeout.
export const endsTimeout = (t: string, e: { ts: number; c: Record<string, unknown> }) =>
  t === 'timeout' && timeoutEnds(e)
// The reason a timeout gives, read at display.
export const timeoutReason = (c: Record<string, unknown>) => reasonOf(c)

// A genesis nonce: 16 random bytes, b64u.
export const NONCE_LEN = 16

// The fields an ACL type reads have their types; fields a newer version adds are kept, unread. A
// genesis of another rules version needs only an integer `rules` (shown read-only).
export function aclContentOk(t: string, c: unknown, rules?: number | null): c is AclContent {
  if (!isRecord(c)) return false
  if (
    t === 'channel' &&
    textOnlyRules(rules) &&
    c.text_only !== undefined &&
    typeof c.text_only !== 'boolean'
  )
    return false
  if (t === 'ban' && atNext(rules) && !banFieldsOk(c)) return false
  if (atNext(rules)) {
    for (const f of NEXT_REQUIRED[t] ?? []) if (c[f] === undefined) return false
    for (const [f, k] of Object.entries(NEXT_SCHEMA[t] ?? {}))
      if (c[f] !== undefined && !KINDS[k](c[f])) return false
    if (t === 'timeout' && !reasonFits(c.reason)) return false
  }
  if (adminRules(rules)) {
    for (const f of ADMIN_REQUIRED[t] ?? []) if (c[f] === undefined) return false
    for (const [f, k] of Object.entries(ADMIN_SCHEMA[t] ?? {}))
      if (c[f] !== undefined && !KINDS[k](c[f])) return false
    if (t === 'admin' && !reasonFits(c.reason)) return false
  }
  if (t === 'genesis')
    return (
      isInt(c.rules, -Infinity) &&
      (!knownRules(c.rules) ||
        (bytesOf(c.nonce, NONCE_LEN) !== null &&
          Array.isArray(c.owners) &&
          c.owners.length > 0 &&
          c.owners.every(o => isRecord(o) && isStr(o.ik)) &&
          isMask(c.everyone_bits) &&
          (c.from === undefined || (isRecord(c.from) && isStr(c.from.srv)))))
    )
  for (const f of REQUIRED[t] ?? []) if (c[f] === undefined) return false
  for (const [f, k] of Object.entries(SCHEMA[t] ?? {}))
    if (c[f] !== undefined && !KINDS[k](c[f])) return false
  if (t === 'device_revoke' && c.seen !== undefined && !isInt(c.seen, -Infinity)) return false
  if (t === 'primary_rotate' && c.keep !== undefined && !isStrList(c.keep)) return false
  return true
}
