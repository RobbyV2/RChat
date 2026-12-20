import { answer, core } from '../core_load'
import { toStored } from '../acl/summary'
import { stopTimers } from './disappear'
import * as storage from './storage'
import * as devices from './devices'
import { sealNow } from './seals'
import { skipsSlowMode, type AdminFact } from '../acl/rules'
import { countOf, dropCache, moveCounts, storedSize } from '../dag'
import { evalKey } from '../eval_store'
import { CANT_TEXT } from '../flows'
import { cleanName } from '../keys'
import { needsGrant } from '../member_gate'
import { memberExtras } from '../../profile_fields'
import {
  chanFactsOf,
  channelsOf,
  permsOf,
  memberOf,
  membersOf,
  membershipOf,
  rankOf,
} from '../state'
import { unindexRoom } from '../search'
import type { ServerCtx } from './context'
import { ServerError, NO_ROOM_TEXT, type Outgoing, type Retired } from './types'
import { type Via, viaField } from '../automation_via'
import { roleMetaContent, type RoleMetaPatch } from './wire_helpers'
export { roleMetaContent, type RoleMetaPatch }

type Action =
  | { op: 'create'; name: string; color: number | null; bits: number }
  | { op: 'edit'; role: string; patch: RoleMetaPatch }
  | { op: 'move'; role: string; pos: number }
  | { op: 'bit'; role: string; bit: number; on: boolean }
  | { op: 'delete'; role: string }
  | { op: 'assign'; to: string; role: string; grandfather: boolean }
  | { op: 'revoke'; to: string; role: string }
  | { op: 'kick'; to: string }
  | { op: 'unban'; to: string; expiry?: number }
  | { op: 'ban'; to: string; wipe: boolean; seconds?: number; purgeH?: number }
  | { op: 'timeout'; to: string; seconds: number }
  | { op: 'admin'; to: string; admin: AdminFact | null }
  | { op: 'leave' }

const messages = {
  permission: CANT_TEXT,
  noSpace: NO_ROOM_TEXT,
  timer: 'Choose a message timer from the list',
  mention: 'Needs the Mention everyone and roles permission',
}

function change(cx: ServerCtx, room: string, action: Action, reason?: string, via?: Via) {
  return cx.locked(room, () => changeNow(cx, room, action, reason, via))
}

// Admission may already hold the room lock while reading the onboarding docs.
async function changeNow(cx: ServerCtx, room: string, action: Action, reason?: string, via?: Via) {
  await cx.ensureRt(room).loading
  const s = cx.sumOf(room)
  const facts = {
    me: cx.me,
    rules: s.rules,
    perms: permsOf(s, cx.me),
    rank: toStored(rankOf(s, cx.me)),
    nameMax: cx.local.server.roleNameMax,
    step: cx.local.server.roleStep,
    positions: action.op === 'create' ? Object.values(s.roles).map(r => r.pos) : undefined,
    current: action.op === 'edit' ? s.roles[action.role] : undefined,
    membership: 'to' in action ? membershipOf(s, action.to) : undefined,
    banUntil: action.op === 'unban' ? memberOf(s, action.to)?.banUntil : undefined,
    now: action.op === 'unban' ? cx.clock.now() : undefined,
  }
  const draft = new (core().ServerRoleWrite)(
    JSON.stringify({ ...action, reason: reason?.toWellFormed?.() ?? reason, ...viaField(via) }),
    JSON.stringify(facts)
  )
  try {
    const refusal = draft.refusal()
    if (refusal) throw new ServerError(messages[refusal])
    return await cx.emitNow(
      room,
      draft.kind(),
      (plan, signedMs) =>
        answer<Record<string, unknown>>(draft.content(JSON.stringify(plan.seen), signedMs)),
      { to: draft.target() }
    )
  } finally {
    draft.free()
  }
}

export function memberRoleNow(
  cx: ServerCtx,
  room: string,
  to: string,
  role: string,
  hold: boolean,
  reason?: string,
  via?: Via
) {
  return changeNow(
    cx,
    room,
    hold ? { op: 'revoke', to, role } : { op: 'assign', to, role, grandfather: false },
    reason,
    via
  )
}

export function adminNow(
  cx: ServerCtx,
  room: string,
  to: string,
  admin: AdminFact | null,
  via?: Via
) {
  return changeNow(cx, room, { op: 'admin', to, admin }, undefined, via)
}

// A new role goes to the bottom of the list.
export async function createRole(
  cx: ServerCtx,
  room: string,
  role: { name: string; color: number | null; bits: number },
  reason?: string
) {
  return change(
    cx,
    room,
    { op: 'create', name: role.name, color: role.color, bits: role.bits },
    reason
  )
}

export function editRole(cx: ServerCtx, room: string, role: string, patch: RoleMetaPatch) {
  return change(cx, room, { op: 'edit', role, patch })
}

export function moveRole(cx: ServerCtx, room: string, role: string, pos: number, reason?: string) {
  return change(cx, room, { op: 'move', role, pos }, reason)
}

export function setRoleBit(
  cx: ServerCtx,
  room: string,
  role: string,
  bit: number,
  on: boolean,
  reason?: string
) {
  return change(cx, room, { op: 'bit', role, bit, on }, reason)
}

export function deleteRole(cx: ServerCtx, room: string, role: string, reason?: string) {
  return change(cx, room, { op: 'delete', role }, reason)
}

// `via`: the automation doc a runner gives it for, and when it is taken back.
export function assignRole(
  cx: ServerCtx,
  room: string,
  ik: string,
  role: string,
  reason?: string,
  via?: Via
) {
  return change(cx, room, { op: 'assign', to: ik, role, grandfather: false }, reason, via)
}

// The onboarding Member role given to someone who was a member before the gate (`gf`): readers
// show no welcome message for it.
export function grandfatherRole(cx: ServerCtx, room: string, ik: string, role: string) {
  return cx.locked(room, async () => {
    await cx.ensureRt(room).loading
    if (!needsGrant(cx.sumOf(room), role, ik)) return
    return changeNow(cx, room, { op: 'assign', to: ik, role, grandfather: true })
  })
}

// Taking a role from someone else carries the watermark of a removal. `via`: the automation doc
// a runner takes it for.
export function revokeRole(
  cx: ServerCtx,
  room: string,
  ik: string,
  role: string,
  reason?: string,
  via?: Via
) {
  return change(cx, room, { op: 'revoke', to: ik, role }, reason, via)
}

// How long until we may post in `ch` again (slow mode): 0 when it's off or leaves us
// out.
export async function slowLeft(cx: ServerCtx, room: string, ch: string) {
  const s = cx.sumOf(room)
  const c = channelsOf(s, cx.local.display).find(x => x.id === ch)
  if (!c?.slow || skipsSlowMode(chanFactsOf(s), cx.me, ch)) return 0
  const last = await cx.host.lastSent(room, cx.me, ch)
  return last === null ? 0 : Math.max(0, last + c.slow * 1000 - cx.clock.now())
}

// Kicking someone invited withdraws the invite. `via`: the automation doc a runner kicks for.
export function kick(cx: ServerCtx, room: string, ik: string, reason?: string, via?: string) {
  return change(cx, room, { op: 'kick', to: ik }, reason, via)
}

// `wipe`: "Also hide all their messages" (needs Manage messages).
// `terms`: an end (ms) and how many hours back the wipe reaches, written only in rooms whose
// rules read them.
// `terms.seconds`: how long the ban lasts from the time it is signed. `via`: the automation doc
// a runner bans for.
export function ban(
  cx: ServerCtx,
  room: string,
  ik: string,
  reason?: string,
  wipe = false,
  terms: { seconds?: number; purgeH?: number } = {},
  via?: Via
) {
  return change(
    cx,
    room,
    { op: 'ban', to: ik, wipe, seconds: terms.seconds, purgeH: terms.purgeH },
    reason,
    via
  )
}

// `via`: the automation doc whose softban a runner lifts.
// A timer names the deadline it observed, checked against the current ban under the room lock.
export function unban(cx: ServerCtx, room: string, ik: string, via?: string, expiry?: number) {
  return change(cx, room, { op: 'unban', to: ik, expiry }, undefined, via)
}

// Times a member out for `seconds` from the time it is signed, in rooms whose rules read
// timeouts. 0 seconds ends the member's timeout. `via`: the automation doc a runner times out for.
export function timeout(
  cx: ServerCtx,
  room: string,
  ik: string,
  seconds: number,
  reason?: string,
  via?: string
) {
  if (!core().serverSupportsTimeout(cx.sumOf(room).rules ?? undefined))
    throw new ServerError(CANT_TEXT)
  return change(cx, room, { op: 'timeout', to: ik, seconds }, reason, via)
}

// Makes `ik` an admin with the management bits `bits` (wire) and, with `adm`, Manage admins;
// null takes their admin away. Only in rooms whose rules have admins.
export function setAdmin(
  cx: ServerCtx,
  room: string,
  ik: string,
  admin: AdminFact | null,
  reason?: string
) {
  if (!core().serverSupportsAdmin(cx.sumOf(room).rules ?? undefined))
    throw new ServerError(CANT_TEXT)
  return change(cx, room, { op: 'admin', to: ik, admin }, reason)
}

// The signed leave's id, when we were in the server.
export async function leave(cx: ServerCtx, room: string): Promise<string | null> {
  const m = cx.myMembership(room)
  // What we posted since our last seal is vouched for before we go.
  if (m === 'join') await sealNow(cx, room).catch(() => {})
  const id = m === 'join' ? await change(cx, room, { op: 'leave' }) : null
  if (id === null) cx.gossip.leave(room)
  await cx.updateRoom(room, cur => ({ ...cur, joining: null }))
  cx.changed(room)
  return id
}

// Leaves every server we are in, for an identity that is being removed from this device: our
// profile in each goes back to the identity's own name with nothing set for that server first,
// when that can be signed. The leaves of servers with other members are handed back, for the
// device to keep them until a member has them.
export async function retire(cx: ServerCtx): Promise<Retired> {
  const kept: string[] = []
  const leaves: Outgoing[] = []
  for (const room of devices.joinedRooms(cx)) {
    const sum = cx.sumOf(room)
    const m = memberOf(sum, cx.me)
    const set = Object.keys(memberExtras(m, cleanName)).length > 0
    if (m?.profile && (m.profile.name !== cx.deps.node.name || set))
      await cx.emit(room, 'profile', () => storage.profileContent(cx)).catch(() => {})
    const others = membersOf(sum).some(o => o.ik !== cx.me && o.m === 'join')
    const id = await leave(cx, room).catch(() => null)
    if (cx.myMembership(room) === 'join') kept.push(room)
    else if (id !== null && others) leaves.push({ room, id })
  }
  return { kept, leaves }
}

// Removes a server we are not in any more from this device. Our device's chain there is kept,
// so if we join again we go on from it (starting over would fork it).
export async function forget(cx: ServerCtx, room: string) {
  const m = cx.myMembership(room)
  if ((m === 'join' || m === 'invite') && !cx.readOnly(room))
    throw new ServerError('Leave the server first')
  cx.gossip.leave(room)
  for (const l of cx.sync.linksOf(room)) cx.sync.unlink(l.session, room)
  const tx = cx.db.transaction(
    ['rooms', 'events', 'children', 'outbox', 'codes', 'meta', 'search', 'dropped'],
    'readwrite'
  )
  const events = tx.objectStore('events')
  let n = 0
  let acl = 0
  let bytes = await unindexRoom(tx.objectStore('search'), room)
  const files = new Set<string>()
  let cursor = await events
    .index('room_seq')
    .openCursor(IDBKeyRange.bound([room, -Infinity], [room, Infinity]))
  while (cursor) {
    const r = cursor.value
    for (const p of (r.wire.ev as { prev?: string[] }).prev ?? [])
      await tx.objectStore('children').delete([p, r.id])
    const k = countOf(r)
    n += k.n
    acl += k.acl
    bytes += storedSize(r.wire)
    for (const h of r.atts ?? []) files.add(h)
    await cursor.delete()
    cursor = await cursor.continue()
  }
  for (const o of await tx.objectStore('outbox').index('room').getAll(room))
    await tx.objectStore('outbox').delete(o.id)
  for (const k of await tx.objectStore('codes').index('room').getAllKeys(room))
    await tx.objectStore('codes').delete(k)
  for (const k of await tx.objectStore('dropped').index('room').getAllKeys(room))
    await tx.objectStore('dropped').delete(k)
  const meta = tx.objectStore('meta')
  // Its per-sender counters and cache; this device's chains stay.
  for (const lo of [`held\n${room}\n`, `share\n${room}\n`])
    await meta.delete(IDBKeyRange.bound(lo, `${lo}\uffff`))
  await dropCache(meta, room)
  await meta.delete(evalKey(room))
  const rec = await tx.objectStore('rooms').get(room)
  if (rec) await moveCounts(meta, rec, { n: -n, acl: -acl, bytes: -bytes })
  await tx.objectStore('rooms').delete(room)
  await tx.done
  cx.rooms.delete(room)
  const rt = cx.rt(room)
  if (rt) {
    stopTimers(cx, rt)
    rt.routes?.links.free()
    rt.queue.clear()
  }
  cx.rts.delete(room)
  cx.host.drop(room)
  // Downloaded files no other message here carries go too; files we sent stay.
  if (files.size) await cx.deps.dms.blobs.release([...files], undefined, true).catch(() => {})
  cx.changed(room)
}
