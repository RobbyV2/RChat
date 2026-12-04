import { commandRole, type AutoEvent, renderTemplate } from '../../automation'
import { isRecord } from '../../bytes'
import { parseRoomPause, roomPaused } from '../../invite_rules'
import { canView, EVERYONE, SEND } from '../acl/rules'
import type { Summary } from '../acl/summary'
import { mayRun, mayRunHere, needsOf, selfService, type Standing } from '../automation_runner'
import type { Via } from '../automation_via'
import { clip } from '../rate'
import { chanFactsOf, channelOf, memberOf, permsOf, rankOf, roleRank } from '../state'
import type { ServerCtx } from './context'
import { editChannel, setJoinsPause, setOverwrite } from './emit'
import { roomName, varsOf } from './post_runs'
import { assignRole, revokeRole } from './roles'
import { carry, type Carried } from './runner'

// The channel, role and join changes of an automation doc as a runner carries them out on an
// event: within the doc author's rights and the runner's (`mayRun`, the shared rule), through the
// room's own ops, each op saying which doc it ran (`via`). Roles go to and from the event's
// member; locks deny @everyone sending in the channel; slow mode and names are the channel's
// own; paused joins are the room's `joins` register. A timed lock, slow mode or role says in its
// `via` when it ends and what was there before, and the runners undo it then (`undo_runs.ts`).

export type ChangeKind =
  | 'add_role'
  | 'remove_role'
  | 'toggle_role'
  | 'lock_channel'
  | 'unlock_channel'
  | 'slowmode'
  | 'rename_channel'
  | 'pause_joins'

export interface ChangeAction {
  aid: string
  kind: ChangeKind
  role: string | null
  // The channel it names; null for the event's own.
  channel: string | null
  seconds: number
  minutes: number
  text: string
  // How long a lock, slow mode or role lasts; 0 for good.
  forSeconds: number
}

const num = (v: unknown) => (typeof v === 'number' && Number.isFinite(v) && v >= 0 ? v : 0)
const str = (v: unknown) => (typeof v === 'string' ? v : null)

// The channel a place names: `{channel: id}`, or the event's own for `here` or none.
const placeOf = (v: unknown) => (isRecord(v) ? str(v.channel) : null)

// The role a role action names: a role of the room, or the role of the option `event`'s command
// run picked for the choice argument it names.
const roleOf = (body: Record<string, unknown>, role: unknown, event?: AutoEvent) =>
  str(role) ??
  (isRecord(role) && typeof role.arg === 'string' && event?.args
    ? commandRole(body, role.arg, event.args)
    : null)

// The actions of a doc a runner carries out as changes, on `event`.
export const changeActions = (body: Record<string, unknown>, event?: AutoEvent): ChangeAction[] =>
  (Array.isArray(body.actions) ? body.actions : []).flatMap(a =>
    isRecord(a) &&
    typeof a.type === 'string' &&
    typeof a.aid === 'string' &&
    carry(a.type) === 'change'
      ? [
          {
            aid: a.aid,
            kind: a.type as ChangeKind,
            role: roleOf(body, a.role, event),
            channel: a.type === 'rename_channel' ? str(a.channel) : placeOf(a.channel),
            seconds: num(a.seconds),
            minutes: num(a.minutes),
            text: typeof a.text === 'string' ? a.text : '',
            forSeconds:
              a.type === 'lock_channel' || a.type === 'slowmode' || a.type === 'add_role'
                ? num(a.for_seconds)
                : 0,
          },
        ]
      : []
  )

// One event of a doc, as its runners see it.
export interface ChangeRun {
  s: Summary
  author: string
  me: string
  doc: string
  event: AutoEvent
  // Each `toggle_role`, resolved when the event came: true gives the role.
  toggles: Record<string, boolean>
}

const standingOf = (s: Summary, ik: string): Standing => ({
  bits: permsOf(s, ik),
  rank: rankOf(s, ik),
})

const holds = (s: Summary, ik: string, role: string) => {
  const m = memberOf(s, ik)
  return m?.m === 'join' && m.roles.includes(role)
}

// Resolves each `toggle_role` of `actions` to giving or taking from what the event's member
// holds now, so no runner flips it back later.
export const togglesOf = (
  s: Summary,
  actions: readonly ChangeAction[],
  member: string | undefined
): Record<string, boolean> =>
  Object.fromEntries(
    actions
      .filter(a => a.kind === 'toggle_role' && a.role)
      .map(a => [a.aid, !member || !holds(s, member, a.role as string)])
  )

// Whether the action gives its role (`true`), takes it (`false`), or isn't a role action.
const gives = (r: ChangeRun, a: ChangeAction): boolean | null =>
  a.kind === 'add_role'
    ? true
    : a.kind === 'remove_role'
      ? false
      : a.kind === 'toggle_role'
        ? (r.toggles[a.aid] ?? null)
        : null

const channelFor = (r: ChangeRun, a: ChangeAction) => a.channel ?? r.event.channel ?? null

// What @everyone's overwrite of `ch` allows and denies.
const everyoneIn = (s: Summary, ch: string) =>
  s.overwrites[ch]?.[`r:${EVERYONE}`] ?? { allow: 0, deny: 0 }

// The name a rename gives, rendered by the shared template rules.
const nameFor = (cx: ServerCtx, room: string, r: ChangeRun, a: ChangeAction) =>
  clip(
    renderTemplate(
      a.text,
      varsOf(r.s, ik => cx.nameOf(ik, room), roomName(cx, room), r.event.member?.name, r.event)
    ).trim(),
    cx.local.server.nameMax
  )

// Whether the author and this runner may both carry out `a` on the event here: each holds what
// it needs under the room's rules; for a role, each outranks the member and the role, and a
// role given passes the self-service rule with both sides' bits; for a channel, each views it.
export const mayCarryChange = (r: ChangeRun, a: ChangeAction): boolean => {
  const rules = r.s.rules ?? undefined
  const needs = needsOf(a.kind, r.s.rules)
  if (needs === null) return false
  const author = standingOf(r.s, r.author)
  const runner = standingOf(r.s, r.me)
  const give = gives(r, a)
  if (a.kind === 'pause_joins') return mayRunHere(author, runner, needs, rules)
  if (give !== null || a.kind === 'toggle_role') {
    const target = r.event.member?.name
    const role = a.role
    if (!target || !role || give === null || !r.s.roles[role]) return false
    if (memberOf(r.s, target)?.m !== 'join') return false
    if (give && target === r.me) return false
    const ranks = mayRun(
      author,
      runner,
      needs,
      { rank: rankOf(r.s, target) },
      { rank: roleRank(r.s, role) },
      rules
    )
    if (!ranks) return false
    return (
      !give ||
      selfService(r.s.roles[role].bits ?? 0, false, author.bits & runner.bits, rules) === null
    )
  }
  const ch = channelFor(r, a)
  if (!ch || !channelOf(r.s, ch)) return false
  if (![r.author, r.me].every(ik => canView(chanFactsOf(r.s), ik, ch))) return false
  return mayRunHere(author, runner, needs, rules)
}

interface ChangeState {
  // When this device renamed each channel, by room and channel.
  renamed: Map<string, number>
}

const states = new WeakMap<object, ChangeState>()

const stateOf = (cx: ServerCtx): ChangeState => {
  let st = states.get(cx)
  if (!st) {
    st = { renamed: new Map() }
    states.set(cx, st)
  }
  return st
}

// How long a channel keeps a name a runner gave it before this device renames it again.
export const RENAME_EVERY_MS = 10 * 60_000

// Whether the effect of `a` is there already: the role given or taken, the channel locked,
// unlocked, slowed or named so, joins paused. The next runner in the election then stands down.
export function changeDone(cx: ServerCtx, room: string, r: ChangeRun, a: ChangeAction): boolean {
  const give = gives(r, a)
  if (give !== null) {
    const target = r.event.member?.name
    return !target || !a.role || holds(r.s, target, a.role) === give
  }
  if (a.kind === 'toggle_role') return true
  if (a.kind === 'pause_joins') return roomPaused(parseRoomPause(r.s.joins), cx.clock.now())
  const ch = channelFor(r, a)
  const c = ch ? channelOf(r.s, ch) : undefined
  if (!ch || !c) return true
  switch (a.kind) {
    case 'lock_channel':
      return (everyoneIn(r.s, ch).deny & SEND) !== 0
    case 'unlock_channel':
      return (everyoneIn(r.s, ch).deny & SEND) === 0
    case 'slowmode':
      return (typeof c.slow === 'number' && c.slow > 0 ? c.slow : 0) === a.seconds
    case 'rename_channel':
      return c.name === nameFor(cx, room, r, a)
  }
  return true
}

// Carries out `a` for doc `r.doc` on this device.
export async function carryChange(
  cx: ServerCtx,
  room: string,
  r: ChangeRun,
  a: ChangeAction
): Promise<Carried> {
  if (!mayCarryChange(r, a)) return 'refused'
  if (changeDone(cx, room, r, a)) return 'skipped'
  const ch = channelFor(r, a)
  const give = gives(r, a)
  const timed = (was = 0): Via =>
    a.forSeconds > 0 ? { auto: r.doc, until: cx.clock.now() + a.forSeconds * 1000, was } : r.doc
  try {
    if (give !== null) {
      const target = r.event.member?.name as string
      const role = a.role as string
      if (give) await assignRole(cx, room, target, role, undefined, timed())
      else await revokeRole(cx, room, target, role, undefined, r.doc)
      return 'done'
    }
    switch (a.kind) {
      case 'pause_joins':
        await setJoinsPause(cx, room, { until: cx.clock.now() + a.minutes * 60_000 }, r.doc)
        break
      case 'lock_channel':
      case 'unlock_channel': {
        const o = everyoneIn(r.s, ch as string)
        const lock = a.kind === 'lock_channel'
        await setOverwrite(
          cx,
          room,
          ch as string,
          `r:${EVERYONE}`,
          lock ? o.allow & ~SEND : o.allow,
          lock ? o.deny | SEND : o.deny & ~SEND,
          undefined,
          lock ? timed() : r.doc
        )
        break
      }
      case 'slowmode': {
        const was = channelOf(r.s, ch as string)?.slow
        const before = typeof was === 'number' && was > 0 ? was : 0
        await editChannel(cx, room, ch as string, { slow: a.seconds }, timed(before))
        break
      }
      case 'rename_channel': {
        const key = `${room}\n${ch}`
        const last = stateOf(cx).renamed.get(key)
        if (last !== undefined && cx.clock.now() - last < RENAME_EVERY_MS) return 'skipped'
        await editChannel(cx, room, ch as string, { name: nameFor(cx, room, r, a) }, r.doc)
        stateOf(cx).renamed.set(key, cx.clock.now())
        break
      }
    }
  } catch {
    return 'failed'
  }
  return 'done'
}
