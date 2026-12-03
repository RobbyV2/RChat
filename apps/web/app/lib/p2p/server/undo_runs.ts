import { ready, type UndoObject, type UndoTouch, undoOwners } from '../../automation'
import { NO_RUNS, runsHere } from '../../automation_device'
import { isRecord } from '../../bytes'
import { mayUnban } from '../../perms'
import { canView, EVERYONE, SEND, tiered } from '../acl/rules'
import type { Summary } from '../acl/summary'
import { mayRun, mayRunHere, needsOf, type Standing } from '../automation_runner'
import { timedOf, viaOf } from '../automation_via'
import { serverWire, type EventRecord } from '../db'
import { chanFactsOf, channelOf, memberOf, membershipOf, permsOf, rankOf, roleRank } from '../state'
import type { ServerCtx } from './context'
import { editChannel, setOverwrite } from './emit'
import { revokeRole, unban } from './roles'
import { managesHere, take, type Taken, type Turn } from './runner'

// The undo of the timed changes runners make: a lock, a slow mode or a role for a time, and a
// softban's ban. The runner's op says in its `via` when it ends and what was there before. Every
// device that runs automations in the room reads those ops from the room's records, and once one
// is due the members online who may undo it take turns (`take`): the first undoes it with an op
// naming the doc, and the others see it done. An undo is owed only while no later op changed the
// same object (the shared marker rule, `undoOwners`): a moderator's lock, unlock, slow mode, role
// change, ban or unban since then keeps what they did. A device that comes online after the end
// undoes it then.

// A timed change still owed its undo.
export interface Timed {
  op: string
  doc: string
  // When it ends (ms).
  until: number
  undo: Undo
}

export type Undo =
  | { kind: 'lock'; ch: string }
  | { kind: 'slow'; ch: string; was: number }
  | { kind: 'role'; to: string; role: string }
  | { kind: 'ban'; to: string }

// The ops that change the objects a timed change can own.
const KINDS = ['chperm', 'channel', 'assign', 'revoke', 'ban', 'unban'] as const

const everyone = `r:${EVERYONE}`
const slowOf = (c: Record<string, unknown>) =>
  typeof c.slow === 'number' && Number.isSafeInteger(c.slow) && c.slow > 0 ? c.slow : 0

// What one op changes, and the timed change it makes, if any.
const touchOf = (
  room: string,
  r: EventRecord,
  slows: Map<string, number>
): { object: UndoObject; timed: Timed | null } | null => {
  const c = serverWire(r).c
  if (!isRecord(c)) return null
  const timed = timedOf(c)
  const doc = viaOf(c)
  const owed = (undo: Undo): Timed | null =>
    timed && doc ? { op: r.id, doc, until: timed.until, undo } : null
  const to = typeof c.to === 'string' ? c.to : null
  switch (r.type) {
    case 'chperm': {
      if (typeof c.ch !== 'string' || c.subj !== everyone) return null
      const locks = typeof c.deny === 'number' && (c.deny & SEND) !== 0
      const object: UndoObject = { kind: 'lock', channel: c.ch }
      return { object, timed: locks ? owed({ kind: 'lock', ch: c.ch }) : null }
    }
    case 'channel': {
      if (typeof c.id !== 'string') return null
      const slow = slowOf(c)
      const before = slows.get(c.id)
      slows.set(c.id, slow)
      const made = timed && slow > 0 ? owed({ kind: 'slow', ch: c.id, was: timed.was }) : null
      if (!made && before === slow) return null
      return { object: { kind: 'slow', channel: c.id }, timed: made }
    }
    case 'assign':
    case 'revoke': {
      if (!to || typeof c.role !== 'string') return null
      const object: UndoObject = { kind: 'role', server: room, user: to, role: c.role }
      const made = r.type === 'assign' ? owed({ kind: 'role', to, role: c.role }) : null
      return { object, timed: made }
    }
    case 'ban':
    case 'unban': {
      if (!to) return null
      const object: UndoObject = { kind: 'ban', server: room, user: to }
      return { object, timed: r.type === 'ban' ? owed({ kind: 'ban', to }) : null }
    }
  }
  return null
}

// The timed changes of `room` still owed their undo, read from its admitted records.
export async function owedIn(cx: ServerCtx, room: string): Promise<Timed[]> {
  const of = (type: string) =>
    cx.db.getAllFromIndex(
      'events',
      'room_type_sort',
      IDBKeyRange.bound([room, type, ''], [room, type, '￿'])
    )
  const recs = (await Promise.all(KINDS.map(of)))
    .flat()
    .filter((r): r is EventRecord & { aseq: number } => r.aseq !== undefined)
    .sort((a, b) => a.aseq - b.aseq)
  const slows = new Map<string, number>()
  const touches: UndoTouch[] = []
  const made = new Map<string, Timed>()
  for (const r of recs) {
    const t = touchOf(room, r, slows)
    if (!t) continue
    touches.push({ object: t.object, ...(t.timed ? { undo: t.timed.op } : {}) })
    if (t.timed) made.set(t.timed.op, t.timed)
  }
  if (!made.size) return []
  return undoOwners(touches).flatMap(op => {
    const t = made.get(op)
    return t ? [t] : []
  })
}

const standingOf = (s: Summary, ik: string): Standing => ({
  bits: permsOf(s, ik),
  rank: rankOf(s, ik),
})

// Whether `ik` may sign the undo of `t` by the room's rules now. The doc's author and its
// rights don't count: the undo is bounded by the change it takes back.
export const mayUndo = (s: Summary, ik: string, t: Timed): boolean => {
  if (membershipOf(s, ik) !== 'join') return false
  const rules = s.rules ?? undefined
  const me = standingOf(s, ik)
  const u = t.undo
  switch (u.kind) {
    case 'lock':
    case 'slow': {
      const needs = needsOf(u.kind === 'lock' ? 'unlock_channel' : 'slowmode', s.rules)
      if (needs === null || !channelOf(s, u.ch) || !canView(chanFactsOf(s), ik, u.ch)) return false
      return mayRunHere(me, me, needs, rules)
    }
    case 'role': {
      const needs = needsOf('remove_role', s.rules)
      if (needs === null || u.to === ik || !s.roles[u.role]) return false
      return mayRun(me, me, needs, { rank: rankOf(s, u.to) }, { rank: roleRank(s, u.role) }, rules)
    }
    case 'ban': {
      const m = memberOf(s, u.to)
      const needs = needsOf('ban', s.rules)
      if (m?.m !== 'ban' || needs === null || (me.bits & needs) === 0) return false
      return !m.banRank || mayUnban(tiered(me.rank), tiered(m.banRank))
    }
  }
}

// Whether what `t` would put back is so already: the channel unlocked or at its old slow mode,
// the role not held, the member not banned.
export const restored = (s: Summary, t: Timed): boolean => {
  const u = t.undo
  switch (u.kind) {
    case 'lock':
      return ((s.overwrites[u.ch]?.[everyone]?.deny ?? 0) & SEND) === 0
    case 'slow': {
      const c = channelOf(s, u.ch)
      return !c || slowOf(c as Record<string, unknown>) === u.was
    }
    case 'role': {
      const m = memberOf(s, u.to)
      return m?.m !== 'join' || !m.roles.includes(u.role)
    }
    case 'ban':
      return membershipOf(s, u.to) !== 'ban'
  }
}

// Signs the undo of `t` on this device, naming its doc.
export async function undoOn(cx: ServerCtx, room: string, t: Timed) {
  const s = cx.sumOf(room)
  const u = t.undo
  switch (u.kind) {
    case 'lock': {
      const o = s.overwrites[u.ch]?.[everyone] ?? { allow: 0, deny: 0 }
      return setOverwrite(cx, room, u.ch, everyone, o.allow, o.deny & ~SEND, undefined, t.doc)
    }
    case 'slow':
      return editChannel(cx, room, u.ch, { slow: u.was }, t.doc)
    case 'role':
      return revokeRole(cx, room, u.to, u.role, undefined, t.doc)
    case 'ban':
      return unban(cx, room, u.to, t.doc)
  }
}

// The turns of undos are not any automation's: a device's choice to skip one automation or
// one author doesn't stop them, and neither does Pause all.
export const UNDO_RUN = 'undo:'

interface UndoState {
  owed: Map<string, { mark: number; timed: Timed[] }>
  // Undos this device found with nothing left to put back.
  settled: Set<string>
}

const states = new WeakMap<object, UndoState>()

const stateOf = (cx: ServerCtx): UndoState => {
  let st = states.get(cx)
  if (!st) {
    st = { owed: new Map(), settled: new Set() }
    states.set(cx, st)
  }
  return st
}

// What `room` still owes, read again when its admitted state changed.
const owedNow = async (cx: ServerCtx, st: UndoState, room: string) => {
  const mark = cx.sumOf(room).count
  const kept = st.owed.get(room)
  if (kept?.mark === mark) return kept.timed
  const timed = await owedIn(cx, room)
  st.owed.set(room, { mark, timed })
  return timed
}

const autoDocs = (cx: ServerCtx, room: string) =>
  cx.db.countFromIndex(
    'events',
    'room_type_sort',
    IDBKeyRange.bound([room, 'auto', ''], [room, 'auto', '￿'])
  )

// The turn of the undo of `t`.
export const undoTurn = (cx: ServerCtx, room: string, t: Timed): Turn => {
  const st = stateOf(cx)
  return {
    room,
    event: `undo\n${t.op}`,
    authors: [],
    automation: UNDO_RUN,
    locked: true,
    pausable: false,
    moderation: t.undo.kind === 'ban',
    allowed: s => mayUndo(s, cx.me, t),
    eligible: (s, ik) => managesHere(s, ik) && mayUndo(s, ik, t),
    done: async s => {
      if (st.settled.has(t.op)) return true
      if (restored(s, t)) {
        st.settled.add(t.op)
        return true
      }
      return !(await owedNow(cx, st, room)).some(x => x.op === t.op)
    },
    act: async () => {
      await undoOn(cx, room, t)
    },
  }
}

// Takes a turn on each undo of `room` that is due, when this device runs automations there.
// Called on every tick; a room with no automation docs costs one count.
export async function undoDue(cx: ServerCtx, room: string): Promise<Taken[]> {
  const s = cx.sumOf(room)
  if (s.upgraded || s.rules === null) return []
  if (!runsHere(cx.deps.automations?.() ?? NO_RUNS, room, managesHere(s, cx.me))) return []
  if (!(await autoDocs(cx, room))) return []
  await ready()
  const st = stateOf(cx)
  const now = cx.clock.now()
  const due = (await owedNow(cx, st, room)).filter(t => t.until <= now && !st.settled.has(t.op))
  return Promise.all(due.map(t => take(cx, undoTurn(cx, room, t))))
}
