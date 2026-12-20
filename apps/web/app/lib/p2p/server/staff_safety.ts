import { quarantineSnapshots, staffWindows } from '../../automation'
import { isRecord } from '../../bytes'
import { parseRoomPause } from '../../invite_rules'
import { adminMaskOf, assignBit, rulesOf } from '../acl/rules'
import type { Docs } from '../automation_docs'
import { mayRun } from '../automation_runner'
import { viaOf } from '../automation_via'
import { serverWire, type EventRecord } from '../db'
import { isOwner, mayGiveAdmin, memberOf, permsOf, rankOf, roleRank } from '../state'
import type { ServerCtx } from './context'
import { adminNow, memberRoleNow } from './roles'
import { ServerError } from './types'

const acl = async (cx: ServerCtx, room: string, types: string[]) => {
  const rows = await Promise.all(
    types.map(type =>
      cx.db.getAllFromIndex(
        'events',
        'room_type_sort',
        IDBKeyRange.bound([room, type, ''], [room, type, '\uffff'])
      )
    )
  )
  return rows.flat().flatMap(r => {
    if (r.layer === 'c' || r.aseq === undefined || r.unreadable || r.purged || r.imp) return []
    const c = serverWire(r).c
    if (!isRecord(c)) return []
    return [
      {
        c,
        id: r.id,
        by: r.sender,
        seq: r.aseq,
        at: Math.floor(r.effTs / 1000),
        kind: r.type,
        to: typeof c.to === 'string' ? c.to : '',
      },
    ]
  })
}

const counted = ['ban', 'kick', 'role_del']

// Only scan ACL history for an admitted change a live rule watches. A rejoin after a kick
// cannot retroactively change the member's age at the kick.
export async function staffEvents(
  cx: ServerCtx,
  room: string,
  docs: Docs,
  fresh: readonly EventRecord[]
) {
  const ids = fresh.filter(r => r.aseq !== undefined && counted.includes(r.type)).map(r => r.id)
  if (
    !ids.length ||
    !docs.autos.some(
      a =>
        isRecord(a.doc.body.trigger) &&
        a.doc.body.trigger.type === 'staff_action_rate' &&
        a.doc.body.enabled !== false
    )
  )
    return []
  const events = await acl(cx, room, ['join', 'joins', ...counted])
  const rows = events.map(({ c, ...row }) => {
    const doc = docs.autos.find(d => d.doc.id === viaOf(c))
    const actions = doc?.doc.body.actions
    const automatic =
      Array.isArray(actions) && actions.some(a => isRecord(a) && a.type === row.kind)
    const raid =
      row.kind === 'joins' &&
      isRecord(doc?.doc.body.trigger) &&
      doc.doc.body.trigger.type === 'join_rate'
        ? parseRoomPause(c)?.until
        : null
    return {
      ...row,
      kind: row.kind === 'role_del' ? 'role.delete' : row.kind,
      automatic,
      raid_until: typeof raid === 'number' ? Math.floor(raid / 1000) : null,
    }
  })
  return staffWindows(rows, ids)
}

export async function snapshots(cx: ServerCtx, room: string, memberRole: string) {
  const events = await acl(cx, room, ['join', 'assign', 'revoke', 'admin'])
  return quarantineSnapshots(
    events.map(({ c, ...row }) => ({
      ...row,
      role: typeof c.role === 'string' ? c.role : '',
      group:
        viaOf(c) &&
        isRecord(c.via) &&
        typeof c.via.quarantine === 'string' &&
        /^[A-Za-z0-9_-]{1,64}$/.test(c.via.quarantine)
          ? JSON.stringify([row.by, viaOf(c), c.via.quarantine])
          : null,
      on: c.on === true,
      adm: c.adm === true,
      bits:
        typeof c.bits === 'number' &&
        Number.isInteger(c.bits) &&
        c.bits >= 0 &&
        c.bits <= 0x7fffffff
          ? c.bits
          : 0,
    })),
    memberRole
  )
}

// Called inside the room lock. Revalidate every surviving grant before the first signed
// write. Sign the Member role last so an interrupted restoration can be retried.
export async function restoreNow(cx: ServerCtx, room: string, ik: string, memberRole: string) {
  const saved = (await snapshots(cx, room, memberRole))[ik]
  const s = cx.sumOf(room)
  const member = memberOf(s, ik)
  if (
    !saved ||
    member?.m !== 'join' ||
    member.roles.includes(memberRole) ||
    ik === cx.me ||
    isOwner(s, ik)
  )
    throw new ServerError('This member is no longer quarantined')
  const rules = rulesOf(s.rules)
  const actor = { bits: permsOf(s, cx.me), rank: rankOf(s, cx.me) }
  const roles = [
    ...saved.roles.filter(role => s.roles[role] && !member.roles.includes(role)),
    memberRole,
  ]
  for (const role of roles) {
    if (
      !mayRun(
        actor,
        actor,
        assignBit(rules),
        { rank: rankOf(s, ik) },
        { rank: roleRank(s, role) },
        rules
      ) ||
      (s.roles[role].bits & ~actor.bits) !== 0
    )
      throw new ServerError('You cannot restore all of this member’s roles')
  }
  if (saved.admin && !mayGiveAdmin(s, cx.me, ik, adminMaskOf(saved.admin, rules)))
    throw new ServerError('You cannot restore this member’s admin permissions')
  for (const role of roles.slice(0, -1)) await memberRoleNow(cx, room, ik, role, false)
  if (saved.admin) await adminNow(cx, room, ik, saved.admin)
  await memberRoleNow(cx, room, ik, memberRole, false)
}
