import { ready, selfService } from '../../automation'
import { ROLE_MEMORY_RUN } from '../../automation_device'
import { isRecord } from '../../bytes'
import { assignBit, rulesOf } from '../acl/rules'
import type { Summary } from '../acl/summary'
import { autoMemory } from '../automation_docs'
import { mayRun } from '../automation_runner'
import { serverWire, type EventRecord } from '../db'
import { isOwner, managesAutomationsIn, memberOf, permsOf, rankOf, roleRank } from '../state'
import { assembled, memberRole } from './admission'
import type { ServerCtx } from './context'
import { roomDocs } from './docs'
import { assignRole } from './roles'
import { managesHere, take, type Turn } from './runner'

// Role memory on a P2P server: with the room's `auto_state` saying `memory`, a member let in again
// within `ROLE_MEMORY_DAYS` of leaving gets back the roles they held just before it (a kick or a
// ban keeps nothing), as this device reads them from the room's role ops. A device that gives
// roles takes the turn, and gives back only roles that the member who turned it on and the device
// may both give (`mayRun`) and that a member may get by their own act (`selfService`), so a role
// with permissions never comes back on its own.

export const ROLE_MEMORY_DAYS = 30

const DAY_MS = 86_400_000

// Whether `ik` may turn role memory on or off, and stays its setter: an owner, or a member who
// manages automations and admins.
export const mayRemember = (s: Summary, ik: string) =>
  managesAutomationsIn(s, ik) && (isOwner(s, ik) || s.members[ik]?.admin?.adm === true)

const contentOf = (r: EventRecord): Record<string, unknown> => {
  const c = serverWire(r).c
  return isRecord(c) ? c : {}
}

const ofTypes = async (cx: ServerCtx, room: string, types: readonly string[]) =>
  (
    await Promise.all(
      types.map(t =>
        cx.db.getAllFromIndex(
          'events',
          'room_type_sort',
          IDBKeyRange.bound([room, t, ''], [room, t, '￿'])
        )
      )
    )
  ).flat()

// Who turned role memory on: the sender of the `auto_state` write, among those that count here
// in admission order, that last switched `memory` from off to on, when they may set it now
// (`mayRemember`). A write that only carries it forward (a pause) leaves the setter as it was; one
// that switches it on from someone who may not set it counts for nothing.
export async function memorySetter(cx: ServerCtx, room: string): Promise<string | null> {
  const s = cx.sumOf(room)
  if (!autoMemory(s.autoState)) return null
  const recs = (await ofTypes(cx, room, ['auto_state']))
    .filter(r => r.aseq !== undefined)
    .sort((a, b) => (a.aseq ?? 0) - (b.aseq ?? 0))
  if (!recs.length) return null
  const counted = await cx.host.counted(
    room,
    recs.map(r => r.id)
  )
  let on = false
  let setter: string | null = null
  recs.forEach((r, i) => {
    if (counted[i] === false) return
    const memory = autoMemory(contentOf(r))
    if (memory && !on && !mayRemember(s, r.sender)) return
    if (memory && !on) setter = r.sender
    on = memory
  })
  return on ? setter : null
}

// The roles `ik` held just before they last left and when it was (ms), from the role ops that
// count here in admission order; null when they never left, when their last removal was a kick or
// a ban, which keeps nothing, or once a role of theirs other than the Member role (`memberRole`)
// was given or taken since (the roles came back, or a moderator acted), so a restore happens once.
export async function keptRoles(
  cx: ServerCtx,
  room: string,
  ik: string,
  memberRole: string | null = null
): Promise<{ roles: string[]; at: number } | null> {
  const recs = (await ofTypes(cx, room, ['assign', 'revoke', 'kick', 'ban', 'leave']))
    .filter(r => {
      const c = contentOf(r)
      return r.aseq !== undefined && (r.type === 'leave' ? r.sender === ik : c.to === ik)
    })
    .sort((a, b) => (a.aseq ?? 0) - (b.aseq ?? 0))
  if (!recs.length) return null
  const counted = await cx.host.counted(
    room,
    recs.map(r => r.id)
  )
  const held = new Set<string>()
  let last: { roles: string[]; at: number } | null = null
  recs.forEach((r, i) => {
    if (counted[i] === false) return
    const role = contentOf(r).role
    const kept = role === memberRole ? null : (last as { roles: string[] } | null)
    if (r.type === 'assign' && typeof role === 'string') {
      if (kept?.roles.includes(role)) last = null
      held.add(role)
    } else if (r.type === 'revoke' && typeof role === 'string') {
      if (kept) last = null
      held.delete(role)
    } else if (r.type === 'kick' || r.type === 'ban' || r.type === 'leave') {
      last = r.type === 'leave' ? { roles: [...held].sort(), at: r.effTs } : null
      held.clear()
    }
  })
  return last
}

const standingOf = (s: Summary, ik: string) => ({ bits: permsOf(s, ik), rank: rankOf(s, ik) })

// Whether `setter` and this device may both give `role` back to `ik`.
export const mayGiveBack = (s: Summary, setter: string, me: string, ik: string, role: string) => {
  const r = s.roles[role]
  if (!r || memberOf(s, ik)?.m !== 'join') return false
  const rules = rulesOf(s.rules)
  const giver = standingOf(s, setter)
  const runner = standingOf(s, me)
  return (
    mayRun(
      giver,
      runner,
      assignBit(rules),
      { rank: rankOf(s, ik) },
      { rank: roleRank(s, role) },
      rules
    ) && selfService(r.bits ?? 0, false, giver.bits & runner.bits, rules) === null
  )
}

// Giving `ik` back `roles` for the member who turned role memory on: a turn among the devices
// online that give roles.
export const memoryTurn = (
  cx: ServerCtx,
  room: string,
  ik: string,
  setter: string,
  kept: { roles: string[]; at: number },
  skip: string | null
): Turn => {
  const back = (s: Summary) =>
    kept.roles.filter(role => role !== skip && mayGiveBack(s, setter, cx.me, ik, role))
  const holds = (s: Summary, role: string) => memberOf(s, ik)?.roles.includes(role) === true
  return {
    room,
    event: `mem\n${ik}\n${kept.at}`,
    authors: [setter],
    automation: ROLE_MEMORY_RUN,
    locked: false,
    pausable: false,
    moderation: false,
    allowed: s => back(s).length > 0,
    eligible: managesHere,
    done: s => back(s).every(role => holds(s, role)),
    act: async () => {
      const s = cx.sumOf(room)
      for (const role of back(s)) if (!holds(s, role)) await assignRole(cx, room, ik, role)
    },
  }
}

// The members `recs` let in: a join where the room has no Member role, else the Member role given.
const admittedBy = (recs: readonly EventRecord[], role: string | null) =>
  recs.flatMap(r => {
    if (role === null) return r.type === 'join' ? [r.sender] : []
    const c = contentOf(r)
    return r.type === 'assign' && c.role === role && typeof c.to === 'string' ? [c.to] : []
  })

// Gives back the kept roles of the members `recs` let in, while role memory is on.
export async function restoreOn(cx: ServerCtx, room: string, recs: readonly EventRecord[]) {
  const s = cx.sumOf(room)
  if (s.upgraded || s.rules === null || !autoMemory(s.autoState)) return
  const role = memberRole(assembled(await roomDocs(cx, room)), s)
  const admitted = [...new Set(admittedBy(recs, role))]
  if (!admitted.length) return
  await ready()
  const setter = await memorySetter(cx, room)
  if (!setter || !mayRemember(cx.sumOf(room), setter)) return
  for (const ik of admitted) {
    const kept = await keptRoles(cx, room, ik, role)
    if (!kept || cx.clock.now() - kept.at > ROLE_MEMORY_DAYS * DAY_MS) continue
    void take(cx, memoryTurn(cx, room, ik, setter, kept, role))
  }
}
