import { decide, NO_RUNS, ONBOARDING_RUN } from '../../automation_device'
import { MODBITS, ROLES } from '../acl/rules'
import type { Summary } from '../acl/summary'
import { autoPaused, lockedDoc } from '../automation_docs'
import { candidates, type StandDown, standsDown, waitFor } from '../automation_runner'
import { AGREED } from '../limits'
import { can, isOwner, P } from '../state'
import type { ServerCtx } from './context'
import { roomDocs } from './docs'

// This device as a runner of a P2P server's automations. For each event a runner would act on,
// it checks the member's "Run automations on this device" setting and consent, the server's
// Pause all, the authority of the doc's author and its own, and its ACL rate. The members online
// who may run it then take turns in the order every device computes alike; each waits its turn
// and acts only if no one did before it.

export interface Turn {
  room: string
  // Names the event alike on every device.
  event: string
  // Keep a card on one writer while the same runners remain online.
  order?: string
  // Whose docs these are.
  authors: string[]
  // The automation doc's id, or `ONBOARDING_RUN`.
  automation: string
  locked: boolean
  // Whether Pause all stops it.
  pausable: boolean
  // A moderation op (a kick, ban, timeout, hold, role strip, redaction or paused joins): it may
  // use the share of the ACL rate kept for them. Posts and other changes leave that share alone.
  moderation: boolean
  // Whether the author and this runner both cover the action here.
  allowed: (s: Summary) => boolean
  // Whether a member may run it at all, by the ACL: who takes turns.
  eligible: (s: Summary, ik: string) => boolean
  // Whether the effect is there: someone acted already.
  done: (s: Summary) => boolean | Promise<boolean>
  act: () => Promise<void>
}

export type Taken =
  | 'acted'
  | 'seen'
  | 'off'
  | 'excepted'
  | 'declined'
  | 'ask'
  | 'busy'
  | 'not_candidate'
  | 'failed'
  | StandDown

interface RunnerState {
  // When this device made each of its ACL ops, by room.
  ops: Map<string, number[]>
  // Events this device waits its turn on.
  waiting: Set<string>
}

const states = new WeakMap<object, RunnerState>()

const stateOf = (cx: ServerCtx): RunnerState => {
  let st = states.get(cx)
  if (!st) {
    st = { ops: new Map(), waiting: new Set() }
    states.set(cx, st)
  }
  return st
}

const recentOps = (cx: ServerCtx, room: string) => {
  const since = cx.clock.now() - AGREED.win
  const kept = (stateOf(cx).ops.get(room) ?? []).filter(t => t > since)
  stateOf(cx).ops.set(room, kept)
  return kept.length
}

// The ACL ops an identity may make in the window: more for one holding a moderation bit.
const rateOf = (s: Summary, ik: string) =>
  isOwner(s, ik) || can(s, ik, MODBITS) ? AGREED.w3mod : AGREED.w3

// Whether this device's identity runs automations here unless the member chose otherwise.
export const managesHere = (s: Summary, ik: string) =>
  isOwner(s, ik) || can(s, ik, P.ManageServer | ROLES)

// Whether this device takes a turn on `turn` now, or why not. Asks the member about authors it
// would run for and hasn't asked yet.
export function ready(cx: ServerCtx, turn: Turn): Taken | null {
  const s = cx.sumOf(turn.room)
  const d = decide(cx.deps.automations?.() ?? NO_RUNS, turn.room, {
    me: cx.me,
    manages: managesHere(s, cx.me),
    authors: turn.authors,
    automation: turn.automation,
  })
  if (!d.run) {
    if (d.why === 'ask') cx.deps.askAutomations?.(turn.room, d.ask)
    return d.why
  }
  return standsDown({
    paused: turn.pausable && autoPaused(s.autoState),
    locked: turn.locked,
    allowed: turn.allowed(s),
    recent: recentOps(cx, turn.room),
    rate: rateOf(s, cx.me),
    moderation: turn.moderation,
  })
}

// This device's place among the members online who may run `turn`, or null when it is not
// among them.
const placeOf = (cx: ServerCtx, turn: Turn): number | null => {
  const s = cx.sumOf(turn.room)
  const online = [...cx.gossip.online(turn.room), cx.me]
  return waitFor(
    turn.order ?? turn.event,
    candidates({ online }, ik => turn.eligible(s, ik)),
    cx.me
  )
}

// Waits this device's turn on `turn` and acts if nobody did yet. Resolves with what came of it.
export function take(cx: ServerCtx, turn: Turn): Promise<Taken> {
  const first = ready(cx, turn)
  if (first) return Promise.resolve(first)
  const st = stateOf(cx)
  const key = `${turn.room}\n${turn.event}`
  if (st.waiting.has(key)) return Promise.resolve('busy')
  const wait = placeOf(cx, turn)
  if (wait === null) return Promise.resolve('not_candidate')
  st.waiting.add(key)
  const go = async (): Promise<Taken> => {
    if (await turn.done(cx.sumOf(turn.room))) return 'seen'
    const again = ready(cx, turn)
    if (again) return again
    try {
      await turn.act()
    } catch {
      return 'failed'
    }
    st.ops.set(turn.room, [...(st.ops.get(turn.room) ?? []), cx.clock.now()])
    return 'acted'
  }
  return new Promise(done => {
    cx.clock.set(() => {
      void go()
        .catch((): Taken => 'failed')
        .then(taken => {
          st.waiting.delete(key)
          done(taken)
        })
    }, wait)
  })
}

// What a device may run of a server: its onboarding (`ONBOARDING_RUN`) and each automation, with
// who saved it.
export interface Runnable {
  id: string
  name: string
  author: string
  locked: boolean
}

export async function runnables(cx: ServerCtx, room: string): Promise<Runnable[]> {
  const docs = await roomDocs(cx, room)
  const onb = docs.onboarding.requirements
  const named = (body: Record<string, unknown>, id: string) =>
    typeof body.name === 'string' && body.name.trim() ? body.name : id
  return [
    ...(onb && typeof onb.doc.body.member_role === 'string'
      ? [{ id: ONBOARDING_RUN, name: 'Onboarding', author: onb.author, locked: false }]
      : []),
    ...docs.autos.map(a => ({
      id: a.doc.id,
      name: named(a.doc.body, a.doc.id),
      author: a.author,
      locked: lockedDoc(a.doc),
    })),
  ]
}

// The action kinds of automation docs and what a runner does with each. A kind this build
// doesn't know is skipped.
export type ActionKind =
  | 'block'
  | 'delete_message'
  | 'timeout'
  | 'kick'
  | 'ban'
  | 'hold'
  | 'quarantine'
  | 'strip_roles'
  | 'add_role'
  | 'remove_role'
  | 'toggle_role'
  | 'counter_add'
  | 'counter_set'
  | 'notify'
  | 'reply'
  | 'send_message'
  | 'react'
  | 'start_thread'
  | 'pin'
  | 'log'
  | 'alert'
  | 'lock_channel'
  | 'unlock_channel'
  | 'slowmode'
  | 'pause_joins'
  | 'require_approval'
  | 'rename_channel'
  | 'delete_older'
  | 'webhook_out'
  | 'report'
  | 'post_panel'
  | 'open_ticket'
  | 'create_room'
  | 'repost'
  | 'sticky'
  | 'post_giveaway'

// What a runner does with one action of a doc: a moderation kind, a post or a change of roles,
// channels or joins it carries out through the ops the room has, or one it skips.
export type Carry =
  | 'moderation'
  | 'post'
  | 'change'
  | 'cleanup'
  | 'kit'
  | 'local'
  | 'report'
  | 'webhook'
  | 'not_built'
  | 'unknown'

// What came of one action on this device.
export type Carried = 'done' | 'skipped' | 'refused' | 'failed' | 'not_built' | 'unknown'

const never = (kind: never): Carry => {
  void kind
  return 'unknown'
}

// What a runner does with one action of a doc. Kicks, bans, timeouts, holds, role strips,
// message deletes and a guard's block (the deletion of what it matched); messages, replies,
// thread starts, reactions and pins; roles given and taken, channel locks, slow mode and names,
// and paused joins; channel cleanups; and starboard and sticky posts are carried out; the rest are
// not built on P2P yet.
export const carry = (kind: string): Carry => {
  const k = kind as ActionKind
  switch (k) {
    case 'block':
    case 'delete_message':
    case 'timeout':
    case 'kick':
    case 'ban':
    case 'hold':
    case 'strip_roles':
      return 'moderation'
    case 'quarantine':
      return 'not_built'
    case 'add_role':
    case 'remove_role':
    case 'toggle_role':
      return 'change'
    case 'reply':
    case 'send_message':
    case 'react':
    case 'start_thread':
    case 'pin':
      return 'post'
    case 'log':
    case 'alert':
      return 'post'
    case 'report':
      return 'report'
    case 'notify':
    case 'post_panel':
      return 'not_built'
    case 'repost':
    case 'sticky':
    case 'open_ticket':
      return 'kit'
    case 'counter_add':
    case 'counter_set':
      return 'local'
    case 'lock_channel':
    case 'unlock_channel':
    case 'slowmode':
    case 'rename_channel':
    case 'pause_joins':
      return 'change'
    case 'delete_older':
      return 'cleanup'
    case 'require_approval':
      return 'not_built'
    case 'webhook_out':
      return 'webhook'
    case 'create_room':
    case 'post_giveaway':
      return 'not_built'
    default:
      return never(k)
  }
}
