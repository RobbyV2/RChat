import { sha256 } from '../crypto/hash'
import { toHex } from '../bytes'
import { utf8 } from './canonical'
import {
  applyWant as wanted,
  type Change,
  collapseSlots,
  counters as countered,
  type GrantRefusal,
  latestPressId,
  mayRun as runs,
  opCap as capped,
  type PanelMode,
  selfService as selfServed,
  stable as settled,
} from '../automation'
import { isRecord } from '../bytes'
import {
  assignBit,
  BAN,
  CHANNELS,
  KICK,
  MESSAGES,
  P,
  type Rank,
  ROLES,
  RULES_VERSION,
  SEND,
  SERVER,
  tiered,
  TIMEOUT,
  VIEW,
} from './acl/rules'
import { type AutoDoc, type Ev, type Held, type Want } from './automation_docs'
import { LOCAL } from './limits'

export type { Change, GrantRefusal, PanelMode }

// Runners of a P2P server's automations: the devices of members who carry out role changes,
// kicks and bans for the docs in `automation_docs.ts`, each within its own rights and the doc
// author's. The rules are the shared ones (`../automation`), so `ready()` there comes first.

// A member's standing at an event's place in the ACL order, with the wire bits of the server's
// rules.
export interface Standing {
  bits: number
  rank: Rank
}

const standing = ({ bits, rank }: Standing) => ({ bits, rank: tiered(rank) })

// A runner carries out an action only when the doc's author and the runner each hold every
// needed bit and each outrank the target and, for a role change, the role. Neither lends rights.
// Whether a runner may carry out an action on the server itself or one of its channels: the
// doc's author and the runner each hold every needed bit.
export const mayRunHere = (
  author: Standing,
  runner: Standing,
  needs: number,
  rules: number = RULES_VERSION
) => runs({ rules, needs, author: standing(author), runner: standing(runner) })

export const mayRun = (
  author: Standing,
  runner: Standing,
  needs: number,
  target: { rank: Rank },
  role?: { rank: Rank },
  rules: number = RULES_VERSION
) =>
  runs({
    rules,
    needs,
    author: standing(author),
    runner: standing(runner),
    target: { rank: tiered(target.rank) },
    role: role && tiered(role.rank),
  })

// Whether a press, an answer or an auto-role may give a role: checked at every grant against
// the role's bits at that place, never only when the doc is saved. `mayGive`: the doc marks the
// role "May give permissions".
export const selfService = (
  roleBits: number,
  mayGive: boolean,
  giverBits: number,
  rules: number = RULES_VERSION
): GrantRefusal | null => selfServed(roleBits, mayGive, giverBits, rules)

export const mayGiveRole = (
  author: Standing,
  runner: Standing,
  target: { rank: Rank },
  role: { rank: Rank; bits: number; mayGive: boolean },
  rules: number = RULES_VERSION
) =>
  mayRun(author, runner, ROLES, target, role, rules) &&
  selfService(role.bits, role.mayGive, author.bits & runner.bits, rules) === null

// What the configured Member role may carry when a runner admits someone.
export const MEMBER_OK = VIEW | SEND | P.MentionEveryone

// Admission gives the Member role within both authorities, and only if the role carries channel
// access and Mention everyone and nothing else.
export const mayAdmit = (
  author: Standing,
  runner: Standing,
  target: { rank: Rank },
  member: { rank: Rank; bits: number },
  rules: number = RULES_VERSION
) =>
  mayRun(author, runner, ROLES, target, member, rules) &&
  (member.bits & ~MEMBER_OK) === 0 &&
  (member.bits & ~(author.bits & runner.bits)) === 0

const ROLE_KINDS = new Set(['add_role', 'remove_role', 'toggle_role', 'hold', 'strip_roles'])

const NEEDS = new Map<string, number>([
  ['kick', KICK],
  ['ban', BAN],
  ['timeout', TIMEOUT],
  ['delete_message', MESSAGES],
  ['block', MESSAGES],
  ['lock_channel', CHANNELS],
  ['unlock_channel', CHANNELS],
  ['slowmode', CHANNELS],
  ['rename_channel', CHANNELS],
  ['delete_older', CHANNELS | MESSAGES],
  ['open_ticket', CHANNELS],
  // Kick, and Manage server for the room's `joins` register.
  ['pause_joins', KICK | SERVER],
])

// The bits an action needs under the room's `rules`, or null for one runners never carry out.
// Giving and taking roles needs what the room's ACL asks of an `assign` or `revoke`.
export const needsOf = (action: string, rules: unknown = RULES_VERSION) =>
  action === 'quarantine'
    ? KICK | assignBit(rules)
    : ROLE_KINDS.has(action)
      ? assignBit(rules)
      : (NEEDS.get(action) ?? null)

// Who is online, as far as this device knows.
export interface Presence {
  online: readonly string[]
}

export const candidates = ({ online }: Presence, mayRunHere: (ik: string) => boolean) =>
  [...new Set(online)].filter(mayRunHere).sort()

const digest = (text: string) => toHex(sha256(utf8(text)))

// The order in which candidates act on an event: ascending SHA-256 of the event id, a line
// feed and the identity key.
export const order = (event: string, among: readonly string[]) =>
  [...new Set(among)]
    .map(ik => ({ ik, h: digest(`${event}\n${ik}`) }))
    .sort((a, b) => (a.h < b.h ? -1 : a.h > b.h ? 1 : a.ik < b.ik ? -1 : 1))
    .map(c => c.ik)

export const STEP_MS = LOCAL.automation.stepMs
export const CAP_MS = LOCAL.automation.stepCapMs
export const delayMs = (place: number) => Math.min(place * STEP_MS, CAP_MS)

// How long `me` waits before acting, or null when it is not a candidate. It acts only if the
// effect has not shown up by then.
export const waitFor = (event: string, among: readonly string[], me: string) => {
  const place = order(event, among).indexOf(me)
  return place === -1 ? null : delayMs(place)
}

// A post, as slot collapse reads it.
export interface Post {
  id: string
  author: string
  // The place in the reader's causal order; the author's time is never used.
  pos: number
  slot?: string
  via?: string
}

export const slotKey = (automation: string, event: string) => `${automation}:${event}`

// Posts with one slot key collapse to the first in causal order, but only among posts whose
// author is a valid runner there. A post from anyone else stays a plain message and never
// hides a real one.
export const collapse = <T extends Post>(posts: T[], valid: (p: T) => boolean) => {
  const out = collapseSlots(posts.map(p => ({ ...p, valid: valid(p) })))
  const shown = new Set(out.shown)
  return { shown: posts.filter(p => shown.has(p.id)), labelled: new Set(out.labelled) }
}

// The change that brings what a member holds to what a press wants, within what the panel's
// buttons and menus can do in its mode: a unique panel holds one role, a limited one at most
// `n`, verify only gives, drop only takes, and a binding pick is never changed. Applying it
// twice changes nothing the second time.
export const applyWant = (
  want: Want,
  held: string[],
  panel: string[],
  role: string,
  mode: PanelMode
): Change => wanted(want, held, panel, role, mode)

// A press of one identity on one panel control, with when this runner got it (for the
// stability rule only).
export interface Press extends Ev {
  want: Want
  at: number
}

// The latest press in the deterministic causal order; a device's own counter is never used.
export const latestPress = (presses: Press[]): Press | null => {
  const last = latestPressId(presses)
  return presses.find(p => p.id === last) ?? null
}

export const reconcile = (
  presses: Press[],
  held: string[],
  panel: string[],
  role: string,
  mode: PanelMode
): Change => {
  const p = latestPress(presses)
  return p === null ? { add: [], remove: [] } : applyWant(p.want, held, panel, role, mode)
}

// Whether a role op caused by press `cause` makes this runner reconcile: only when it knows
// that press and a later one.
export const counters = (presses: Press[], cause: string) => countered(presses, cause)

// How long a press must have been the latest before a runner acts on it.
export const STABLE_MS = LOCAL.automation.stableMs

export const stable = (presses: Press[], now: number) => settled(presses, now)

// The role ops an hour a runner makes per member and panel.
export const OPS_PER_HOUR = LOCAL.automation.opsPerHour

export const opCap = () => capped()

export const PRESS_MAX_AGE_MS = LOCAL.automation.pressMaxAgeMs

// Whether a press this runner first saw at `seen` still counts.
export const pressLive = (seen: number, now: number) => now - seen <= PRESS_MAX_AGE_MS

// Runners keep half of their ACL rate for kicks and bans: whether a panel or reaction-role op
// fits in the other half, given the ops this runner made in the rate's window.
export const roomForPanelOp = (recent: number, rate: number) => (recent + 1) * 2 <= rate

// Whether a runner that made `recent` ACL ops in the rate's window may make one more: kicks and
// bans up to its whole rate, everything else up to half of it.
export const withinRate = (recent: number, rate: number, moderation: boolean) =>
  moderation ? recent + 1 <= rate : roomForPanelOp(recent, rate)

// Why a runner that would act on an event stands down: the server's automations are paused and
// this one isn't locked, the doc's author and the runner don't both cover the action, or the op
// would cut into the share of the runner's ACL rate kept for kicks and bans.
export type StandDown = 'paused' | 'authority' | 'rate'

export interface RunCheck {
  paused: boolean
  locked: boolean
  allowed: boolean
  recent: number
  rate: number
  moderation: boolean
}

export const standsDown = (c: RunCheck): StandDown | null =>
  c.paused && !c.locked
    ? 'paused'
    : !c.allowed
      ? 'authority'
      : !withinRate(c.recent, c.rate, c.moderation)
        ? 'rate'
        : null

// An ACL event about a member, as far as welcome and leave messages read it. `grandfathered`:
// an assign the onboarding wizard sent for a member already there. `held`: the member held the
// role before this assign (a second runner's duplicate).
export interface MemberEvent {
  t: 'join' | 'assign' | 'leave' | 'kick' | 'ban'
  member: string
  role?: string
  grandfathered?: boolean
  held?: boolean
}

export interface LocalCtx {
  // The Member role when the server's onboarding gates by one.
  memberRole: string | null
  // The shared rules' inert template rendering, with this reader's values.
  render: (template: string, tz: unknown, channel: string) => string
}

// A row a reader shows by itself; nothing is posted.
export interface LocalRow {
  auto: string
  kind: 'welcome' | 'leave'
  name: string
  channel: string
  text: string
  savedBy: string
}

const kindOf = (e: MemberEvent, memberRole: string | null): LocalRow['kind'] | null => {
  switch (e.t) {
    case 'join':
      return memberRole === null ? 'welcome' : null
    case 'assign':
      return memberRole !== null && e.role === memberRole && !e.grandfathered && !e.held
        ? 'welcome'
        : null
    case 'leave':
    case 'kick':
    case 'ban':
      return 'leave'
  }
}

const TRIGGER = { welcome: 'member_admitted', leave: 'member_left' } as const

// Whether a `member_left` trigger's `kicked` and `banned` let this leave through: each, when set,
// must match the event.
const LEFT = { leave: [false, false], kick: [true, false], ban: [false, true] } as const
const leftMatches = (trigger: Record<string, unknown>, t: MemberEvent['t']) => {
  if (t !== 'leave' && t !== 'kick' && t !== 'ban') return true
  const [kicked, banned] = LEFT[t]
  const fits = (want: unknown, is: boolean) => want === undefined || want === null || want === is
  return fits(trigger.kicked, kicked) && fits(trigger.banned, banned)
}

// The welcome or leave rows of an ACL event, from the resolved docs whose only action is a
// message and that have no conditions.
export const localRows = (e: MemberEvent, autos: Held<AutoDoc>[], ctx: LocalCtx): LocalRow[] => {
  const kind = kindOf(e, ctx.memberRole)
  if (kind === null) return []
  return autos.flatMap(({ doc, author, channel }): LocalRow[] => {
    const { name, enabled, trigger, actions, conditions } = doc.body
    const [action] = Array.isArray(actions) ? (actions as unknown[]) : []
    if (!isRecord(trigger) || trigger.type !== TRIGGER[kind] || enabled === false) return []
    if (!leftMatches(trigger, e.t)) return []
    if (!Array.isArray(actions) || actions.length !== 1 || !isRecord(action)) return []
    if (action.type !== 'send_message' || typeof action.text !== 'string') return []
    if (Array.isArray(conditions) && conditions.length > 0) return []
    const named = isRecord(action.channel) ? action.channel.channel : undefined
    const where = typeof named === 'string' && named ? named : channel
    if (!where) return []
    try {
      const text = ctx.render(action.text, doc.body.tz, where)
      return [
        {
          auto: doc.id,
          kind,
          name: typeof name === 'string' && name ? name : doc.id,
          channel: where,
          text,
          savedBy: author,
        },
      ]
    } catch {
      return []
    }
  })
}
