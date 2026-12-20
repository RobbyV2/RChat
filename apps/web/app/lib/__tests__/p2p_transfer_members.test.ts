import { expect, test } from 'bun:test'
import { P, RULES_VERSION } from '../p2p/acl/rules'
import type { Summary } from '../p2p/acl/summary'
import type { Carried } from '../p2p/acl_room'
import type { RoomRecord } from '../p2p/db'
import type { ServerCtx } from '../p2p/server/context'
import { CARRY_MEMBER_REGISTERS, giveRoles } from '../p2p/server/transfer'

const member = (value: object) =>
  ({
    rules: RULES_VERSION,
    members: { b: { m: 'join', roles: [], ...value } },
  }) as unknown as Summary

test('a transfer restores only admin rights shared by both records', () => {
  const admin = CARRY_MEMBER_REGISTERS.find(r => r.type === 'admin')!
  const was = { admins: { b: { bits: P.Kick | P.Ban, adm: true } } } as unknown as Carried
  const restore = (bits: number) =>
    admin.content(was, 'b', member({ admin: { bits, adm: false } }), member({}), 0)
  expect(restore(P.Kick | P.ManageRoles)).toEqual({ to: 'b', on: true, bits: P.Kick })
  expect(restore(P.ManageRoles)).toBeNull()
})

test('a profile lock lifted while the new owner was away stays lifted', () => {
  const reg = CARRY_MEMBER_REGISTERS.find(r => r.type === 'profile_reset')!
  const reset = { hide: ['name', 'avatar'], lock: { until: 500, fields: ['bio'] } }
  const was = { resets: { b: reset } } as unknown as Carried
  const old = member({ reset: { hide: ['name'] } })
  expect(reg.content(was, 'b', old, member({}), 100_000)).toEqual({ to: 'b', fields: ['name'] })
})

test('roles and member settings are read afresh after each queued carry write', async () => {
  const old = {
    members: ['b'],
    holds: { b: ['helper', 'mod'] },
    timeouts: { b: 20_000 },
    admins: { b: { bits: P.Ban, adm: true } },
  }
  const carry = { from: 'old', up: 'upgrade', roles: { helper: 'r1', mod: 'r2' }, given: [] }
  const rooms = new Map([['new', { carry } as unknown as RoomRecord]])
  const current = { ...member({}), roles: { r1: {}, r2: {} }, owners: ['owner'] }
  let previous = member({ roles: ['helper', 'mod'], timeoutUntil: 20_000, admin: old.admins.b })
  const writes: unknown[] = []
  let queued = 0
  const emit = async (_room: string, kind: string, make: () => unknown) => {
    // The first signed write races with the timeout and admin change. The role
    // revocation reaches the old copy as the second write waits for its signer.
    if (++queued === 2) previous = member({ roles: ['helper'] })
    writes.push([kind, make()])
    previous = member({ roles: ['helper', 'mod'] })
    return 'event'
  }
  const cx = {
    rooms,
    me: 'owner',
    ensureRt: () => ({ carried: { up: carry.up, s: old } }),
    sumOf: (room: string) => (room === 'old' ? previous : current),
    clock: { now: () => 1000 },
    emit,
    updateRoom: async (room: string, change: (r: RoomRecord) => RoomRecord) => {
      rooms.set(room, change(rooms.get(room)!))
    },
  } as unknown as ServerCtx
  await giveRoles(cx, 'new')
  await giveRoles(cx, 'new')
  expect(queued).toBe(2)
  expect(writes).toEqual([['assign', { to: 'b', role: 'r1' }]])
})
