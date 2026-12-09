import { afterEach, describe, expect, test } from 'bun:test'
import { P, RULES_VERSION, adminRules } from '../p2p/acl/rules'
import type { Summary } from '../p2p/acl/summary'
import { channelMaskOf, managesReports, outranks } from '../p2p/state'
import { bit, hasBit } from '../perms'
import { loadPerms, wasmBuild } from './helpers/perms'
import {
  deliver,
  general,
  Hub,
  joinWithCode,
  makeMember,
  ManualClock,
  pump,
  signed,
  stopAll,
} from './p2p_server_net'

afterEach(stopAll)

const REPORTS = 268435456
const sumOf = (m: { servers: unknown }, room: string) =>
  (m.servers as { sumOf: (room: string) => Summary }).sumOf(room)
const refusal = (run: Promise<unknown>) =>
  run.then(
    () => null,
    (e: unknown) => (e instanceof Error ? e.message : String(e))
  )

const world = async (names: string[]) => {
  await loadPerms(wasmBuild)
  const clock = new ManualClock()
  const hub = new Hub()
  const [a, ...rest] = await Promise.all(names.map(n => makeMember(hub, n, clock)))
  const room = await a.servers.create('Club')
  for (const m of rest) await joinWithCode(clock, a, room, m)
  return { clock, hub, a, rest, room }
}

describe('admins', () => {
  test('a new server has them', () => {
    expect(RULES_VERSION).toBe(6)
    expect([4, 5, 6].map(adminRules)).toEqual([false, false, true])
  })

  test('an owner makes an admin, who acts within their permissions and ranks above roles', async () => {
    const { clock, a, rest, room } = await world(['Alice', 'Bob', 'Cora', 'Dan'])
    const [b, c, d] = rest
    const mods = await a.servers.roles.createRole(room, { name: 'Mods', color: null, bits: P.Kick })
    await a.servers.roles.assignRole(room, c.node.ik, mods)
    await a.servers.roles.setAdmin(room, b.node.ik, { bits: P.Kick | P.ManageMessages, adm: false })
    await pump(clock, () => !!sumOf(b, room).members[b.node.ik]?.admin, 'Bob is an admin')
    const s = sumOf(a, room)
    expect(s.members[b.node.ik].admin).toEqual({ bits: P.Kick | P.ManageMessages, adm: false })
    expect(outranks(s, b.node.ik, c.node.ik)).toBe(true)
    expect(outranks(s, c.node.ik, b.node.ik)).toBe(false)
    expect(s.members[b.node.ik].perms & P.Kick).toBe(P.Kick)
    expect(s.members[b.node.ik].perms & P.ManageServer).toBe(0)
    expect(hasBit(channelMaskOf(s, b.node.ik, general(a, room)), bit('DeleteMessages'))).toBe(true)

    // Without Manage admins an admin appoints nobody.
    expect(
      await refusal(b.servers.roles.setAdmin(room, d.node.ik, { bits: P.Kick, adm: false }))
    ).not.toBeNull()
    // The kick of a member with a role goes through.
    await b.servers.roles.kick(room, c.node.ik)
    await pump(clock, () => sumOf(a, room).members[c.node.ik]?.m === 'leave', 'Cora is out')

    // Taking admin away takes what it gave.
    await a.servers.roles.setAdmin(room, b.node.ik, null)
    await pump(clock, () => !sumOf(b, room).members[b.node.ik]?.admin, 'Bob is no admin')
    expect(sumOf(a, room).members[b.node.ik].perms & P.Kick).toBe(0)
    expect(await refusal(b.servers.roles.kick(room, d.node.ik))).not.toBeNull()
  }, 180_000)

  test('an admin who manages admins appoints within what they hold, and admins never outrank each other', async () => {
    const { clock, a, rest, room } = await world(['Alice', 'Bob', 'Cora', 'Dan'])
    const [b, c, d] = rest
    await a.servers.roles.setAdmin(room, b.node.ik, { bits: P.Kick, adm: true })
    await pump(clock, () => sumOf(b, room).members[b.node.ik]?.admin?.adm === true, 'Bob manages')
    // A mask beyond Bob's own is refused where it is admitted.
    const wide = await signed(b, room, 'admin', { to: c.node.ik, on: true, bits: P.Ban })
    expect(await deliver(a, room, wide.wire, clock.now())).not.toBe('new')
    await b.servers.roles.setAdmin(room, c.node.ik, { bits: P.Kick, adm: false })
    await pump(clock, () => !!sumOf(a, room).members[c.node.ik]?.admin, 'Cora is an admin')
    const s = sumOf(a, room)
    expect(outranks(s, b.node.ik, c.node.ik)).toBe(false)
    expect(outranks(s, c.node.ik, b.node.ik)).toBe(false)
    // Kicking another admin needs a rank above them.
    expect(await refusal(b.servers.roles.kick(room, c.node.ik))).not.toBeNull()
    // An admin may not touch an owner.
    const owner = await signed(b, room, 'admin', { to: a.node.ik, on: true, bits: P.Kick })
    expect(await deliver(c, room, owner.wire, clock.now())).not.toBe('new')
    await b.servers.roles.setAdmin(room, c.node.ik, null)
    await pump(clock, () => !sumOf(d, room).members[c.node.ik]?.admin, 'Cora is no admin')
  }, 180_000)

  test('a leaving admin is no admin when they come back', async () => {
    const { clock, a, rest, room } = await world(['Alice', 'Bob'])
    const [b] = rest
    await a.servers.roles.setAdmin(room, b.node.ik, { bits: P.Kick, adm: false })
    await pump(clock, () => !!sumOf(a, room).members[b.node.ik]?.admin, 'Bob is an admin')
    await b.servers.roles.leave(room)
    await pump(clock, () => sumOf(a, room).members[b.node.ik]?.m === 'leave', 'Bob left')
    await joinWithCode(clock, a, room, b)
    expect(sumOf(a, room).members[b.node.ik]?.admin).toBeUndefined()
  }, 180_000)
})

describe('managers of reports, webhooks and automations', () => {
  test('hold their own permission only', async () => {
    const { clock, a, rest, room } = await world(['Alice', 'Bob'])
    const [b] = rest
    const mods = await a.servers.roles.createRole(room, {
      name: 'Mods',
      color: null,
      bits: P.Kick | P.ManageServer,
    })
    await a.servers.roles.assignRole(room, b.node.ik, mods)
    await pump(clock, () => sumOf(b, room).members[b.node.ik]?.roles.includes(mods), 'Bob has it')
    expect(managesReports(sumOf(a, room), b.node.ik)).toBe(false)
    expect(b.servers.views.view(room)?.hooksManaged).toBe(false)
    await a.servers.roles.setRoleBit(room, mods, REPORTS, true)
    await pump(clock, () => managesReports(sumOf(a, room), b.node.ik), 'Bob gets reports')
  }, 180_000)
})

describe('a closed server', () => {
  test('takes in nobody new: invites and codes are refused where they are admitted', async () => {
    const { clock, hub, a, rest, room } = await world(['Alice', 'Bob'])
    const [b] = rest
    const c = await makeMember(hub, 'Cora', clock)
    await a.servers.emitter.setJoinMode(room, 'closed')
    await pump(clock, () => sumOf(b, room).joinMode?.mode === 'closed', 'Bob sees it closed')
    const add = await signed(a, room, 'add', { to: c.node.ik })
    expect(await deliver(b, room, add.wire, clock.now())).not.toBe('new')
    const code = await signed(a, room, 'code', { h: 'A'.repeat(43) })
    expect(await deliver(b, room, code.wire, clock.now())).not.toBe('new')
    await a.servers.emitter.setJoinMode(room, 'invite')
    await pump(clock, () => sumOf(b, room).joinMode?.mode === 'invite', 'Bob sees it open')
    const again = await signed(a, room, 'add', { to: c.node.ik })
    expect(await deliver(b, room, again.wire, clock.now())).toBe('new')
  }, 180_000)

  test('only an owner or a holder of Manage server closes it', async () => {
    const { clock, a, rest, room } = await world(['Alice', 'Bob'])
    const [b] = rest
    const forged = await signed(b, room, 'join_mode', { mode: 'closed' })
    expect(await deliver(a, room, forged.wire, clock.now())).not.toBe('new')
    expect(sumOf(a, room).joinMode).toBeNull()
  }, 180_000)
})
