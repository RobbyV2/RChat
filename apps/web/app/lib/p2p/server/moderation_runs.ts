import type { AutoEvent } from '../../automation'
import { isRecord } from '../../bytes'
import { assignBit, canView, MESSAGES, mayDelete, timeouts } from '../acl/rules'
import type { Summary } from '../acl/summary'
import { mayRun, needsOf, type Standing } from '../automation_runner'
import {
  adminActsOf,
  isOwner,
  chanFactsOf,
  memberOf,
  membershipOf,
  permsOf,
  rankOf,
  roleRank,
  timedOut,
} from '../state'
import type { ServerCtx } from './context'
import { redact } from './messages'
import { adminNow, memberRoleNow, ban, kick, revokeRole, timeout } from './roles'
import { carry, type Carried } from './runner'

// The moderation actions of an automation doc as a runner carries them out on an event: within
// the doc author's rights and the runner's (`mayRun`, the shared rule), through the room's own
// ops, each op saying which doc it ran (`via`). A kick, ban, timeout, hold or role strip acts on
// the event's member, a delete or a guard's block on the event's message: what a guest posted
// through a bridge has no member, so only those act on it. A softban's ban says in its `via`
// that it ends at once, and the runners lift it (`undo_runs.ts`).

export type ModKind =
  'kick' | 'ban' | 'timeout' | 'hold' | 'quarantine' | 'strip_roles' | 'delete_message' | 'block'

export interface ModAction {
  aid: string
  kind: ModKind
  seconds: number
  purgeH: number
  thenUnban: boolean
  reason: string
}

const num = (v: unknown) => (typeof v === 'number' && Number.isFinite(v) && v >= 0 ? v : 0)

// The actions of a doc a runner carries out.
export const modActions = (body: Record<string, unknown>): ModAction[] =>
  (Array.isArray(body.actions) ? body.actions : []).flatMap(a =>
    isRecord(a) &&
    typeof a.type === 'string' &&
    typeof a.aid === 'string' &&
    carry(a.type) === 'moderation'
      ? [
          {
            aid: a.aid,
            kind: a.type as ModKind,
            seconds: num(a.seconds),
            purgeH: num(a.purge_hours),
            thenUnban: a.then_unban === true,
            reason: typeof a.reason === 'string' ? a.reason : '',
          },
        ]
      : []
  )

// One event of a doc, as its runners see it.
export interface ModRun {
  s: Summary
  author: string
  me: string
  now: number
  event: AutoEvent
  // The onboarding Member role: a hold takes it.
  memberRole: string | null
  staffOp?: string
  // Who wrote the event's message.
  writer?: string
}

const standingOf = (s: Summary, ik: string): Standing => ({
  bits: permsOf(s, ik),
  rank: rankOf(s, ik),
})

// What a guest's post counts as for the rank rules: no member.
const GUEST = 'guest'

const onMessage = (a: ModAction) => a.kind === 'delete_message' || a.kind === 'block'

// The member an action acts on: the event's member, or for a delete or block the message's
// writer, a guest's post being by no member.
const targetOf = (r: ModRun, a: ModAction) =>
  onMessage(a) ? (r.event.author?.kind === 'guest' ? GUEST : r.writer) : r.event.member?.name

// Whether `a` has nothing to act on in this event: a member action on a guest's post.
export const nothingFor = (r: ModRun, a: ModAction) => !targetOf(r, a)

// Whether the author and the runner may both take role `role` from the event's member.
const mayTake = (r: ModRun, target: string, role: string) =>
  mayRun(
    standingOf(r.s, r.author),
    standingOf(r.s, r.me),
    assignBit(r.s.rules),
    { rank: rankOf(r.s, target) },
    { rank: roleRank(r.s, role) },
    r.s.rules ?? undefined
  )

// The roles a strip takes: each the target holds below the author and the runner, but the
// Member role, which only a hold takes.
const strippable = (r: ModRun, target: string) => {
  const m = memberOf(r.s, target)
  const roles = m?.m === 'join' ? [...m.roles] : []
  return roles.filter(role => role !== r.memberRole && mayTake(r, target, role))
}

const holds = (r: ModRun, target: string, role: string) => {
  const m = memberOf(r.s, target)
  return m?.m === 'join' && m.roles.includes(role)
}

// Whether the author and this runner may both carry out `a` on the event here: each views the
// event's channel, holds what it needs and outranks the member it acts on (`mayRun`). A timeout
// needs a room whose rules read timeouts; a hold needs the Member role; deleting the message
// needs each to delete messages in its channel.
export const mayCarry = (r: ModRun, a: ModAction): boolean => {
  const needs = needsOf(a.kind, r.s.rules)
  const target = targetOf(r, a)
  if (needs === null || !target) return false
  const ch = r.event.channel
  if (ch && ![r.author, r.me].every(ik => canView(chanFactsOf(r.s), ik, ch))) return false
  const joined = membershipOf(r.s, target) === 'join'
  const ranks = mayRun(
    standingOf(r.s, r.author),
    standingOf(r.s, r.me),
    needs,
    { rank: rankOf(r.s, target) },
    a.kind === 'hold' && r.memberRole ? { rank: roleRank(r.s, r.memberRole) } : undefined,
    r.s.rules ?? undefined
  )
  switch (a.kind) {
    case 'ban':
      return ranks
    case 'timeout':
      return ranks && joined && timeouts(r.s.rules)
    case 'hold':
      return ranks && joined && !!r.memberRole
    case 'quarantine': {
      const member = memberOf(r.s, target)
      return !!(
        r.staffOp &&
        r.event.kind === 'staff_action_rate' &&
        ranks &&
        joined &&
        isOwner(r.s, r.author) &&
        !isOwner(r.s, target) &&
        target !== r.me &&
        r.memberRole &&
        member?.roles.includes(r.memberRole) &&
        member.roles.every(role => mayTake(r, target, role)) &&
        (!member.admin || [r.me, r.author].every(ik => adminActsOf(r.s, ik, target).revoke))
      )
    }
    case 'strip_roles':
      return ranks && joined
    case 'kick':
      return ranks
    case 'delete_message':
    case 'block':
      return (
        ranks &&
        !!ch &&
        [r.author, r.me].every(ik => mayDelete(chanFactsOf(r.s), ik, ch, timedOut(r.s, ik, r.now)))
      )
  }
}

// Whether the effect of `a` is there already: the member gone, banned, timed out or held, no
// role left to strip, the message deleted. The next runner in the election then stands down.
export async function effectOf(cx: ServerCtx, r: ModRun, room: string, a: ModAction) {
  const target = targetOf(r, a)
  if (!target) return true
  switch (a.kind) {
    case 'kick':
      return membershipOf(r.s, target) !== 'join'
    case 'ban':
      return a.thenUnban
        ? membershipOf(r.s, target) !== 'join'
        : membershipOf(r.s, target) === 'ban'
    case 'timeout':
      return (r.s.members[target]?.timeoutUntil ?? -Infinity) > cx.clock.now()
    case 'quarantine':
    case 'hold':
      return !r.memberRole || !holds(r, target, r.memberRole)
    case 'strip_roles':
      return strippable(r, target).length === 0
    case 'delete_message':
    case 'block': {
      if (!r.event.message) return true
      const msg = await cx.db.get('events', r.event.message)
      return !msg || msg.room !== room || !!msg.redacted || !!msg.purged
    }
  }
}

// Carries out `a` for doc `doc` on this device.
export async function carryOut(
  cx: ServerCtx,
  room: string,
  r: ModRun,
  a: ModAction,
  doc: string
): Promise<Carried> {
  const target = targetOf(r, a)
  if (!target) return 'skipped'
  if (!mayCarry(r, a)) return 'refused'
  if (await effectOf(cx, r, room, a)) return 'skipped'
  const both = (bits: number) =>
    (permsOf(r.s, r.author) & bits) === bits && (permsOf(r.s, r.me) & bits) === bits
  const reason = a.reason.trim() || undefined
  try {
    switch (a.kind) {
      case 'kick':
        await kick(cx, room, target, undefined, doc)
        break
      case 'ban': {
        const wipe = a.purgeH > 0 && both(MESSAGES)
        const via = a.thenUnban ? { auto: doc, until: cx.clock.now() } : doc
        await ban(cx, room, target, undefined, wipe, wipe ? { purgeH: a.purgeH } : {}, via)
        break
      }
      case 'timeout':
        await timeout(cx, room, target, a.seconds, undefined, doc)
        break
      case 'hold':
        await revokeRole(cx, room, target, r.memberRole as string, reason, doc)
        break
      case 'quarantine': {
        const gate = r.memberRole
        const source = r.staffOp
        if (!gate || !source) return 'refused'
        return await cx.locked(room, async (): Promise<Carried> => {
          const now = { ...r, s: cx.sumOf(room), now: cx.clock.now() }
          if (!mayCarry(now, a)) return 'refused'
          const via = { auto: doc, quarantine: source }
          if (memberOf(now.s, target)?.admin) await adminNow(cx, room, target, null, via)
          for (const role of strippable(now, target))
            await memberRoleNow(cx, room, target, role, true, reason, via)
          await memberRoleNow(cx, room, target, gate, true, reason, via)
          return 'done'
        })
      }
      case 'strip_roles':
        for (const role of strippable(r, target))
          await revokeRole(cx, room, target, role, undefined, doc)
        break
      case 'delete_message':
      case 'block':
        await redact(cx, room, r.event.message as string, doc)
        break
    }
  } catch {
    return 'failed'
  }
  return 'done'
}
