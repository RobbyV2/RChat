import { afterEach, describe, expect, test } from 'bun:test'
import { p2pAutomations } from '../automation_source'
import { automationManagerBits, KICK, RULES_VERSION } from '../p2p/acl/rules'
import type { ServerCtx } from '../p2p/server/context'
import { keptRoles, memorySetter } from '../p2p/server/memory_runs'
import { loadAutomation } from './helpers/automation'
import { Hub, joinWithCode, makeMember, ManualClock, pump, stopAll } from './p2p_server_net'

// Role memory on a P2P server: a member who rejoins gets back the roles they had without
// permissions, given by a device that gives roles.

const ctxOf = (servers: unknown) => servers as ServerCtx

describe('role memory on the net', () => {
  afterEach(() => stopAll())

  test('a member who rejoins gets back the roles they may pick themselves', async () => {
    await loadAutomation()
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const c = await makeMember(hub, 'Cora', clock)
    const room = await a.servers.create('Guild')
    await joinWithCode(clock, a, room, c)
    const fans = await a.servers.roles.createRole(room, { name: 'Fans', color: null, bits: 0 })
    const helpers = await a.servers.roles.createRole(room, {
      name: 'Helpers',
      color: null,
      bits: KICK,
    })
    await a.servers.roles.assignRole(room, c.node.ik, fans)
    await a.servers.roles.assignRole(room, c.node.ik, helpers)
    const rolesOf = () => a.servers.sumOf(room).members[c.node.ik]?.roles ?? []
    await pump(clock, async () => rolesOf().length === 2, 'Cora has both', 1_000)

    const automations = p2pAutomations(a.servers, room)
    expect((await automations.list()).roleMemory).toBeNull()
    await automations.setRoleMemory(true)
    expect((await automations.list()).roleMemory).toBe(a.node.ik)
    expect(await memorySetter(ctxOf(a.servers), room)).toBe(a.node.ik)

    await c.servers.roles.leave(room)
    await pump(
      clock,
      async () => a.servers.sumOf(room).members[c.node.ik]?.m === 'leave',
      'Cora left',
      1_000
    )
    expect(await keptRoles(ctxOf(a.servers), room, c.node.ik)).toMatchObject({
      roles: [fans, helpers].sort(),
    })
    await joinWithCode(clock, a, room, c)
    await pump(clock, async () => rolesOf().includes(fans), 'Fans comes back', 1_000)
    await clock.advance(30_000)
    expect(rolesOf()).toEqual([fans])
    expect(await keptRoles(ctxOf(a.servers), room, c.node.ik)).toBeNull()
  }, 180_000)

  test('nothing comes back while it is off', async () => {
    await loadAutomation()
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const c = await makeMember(hub, 'Cora', clock)
    const room = await a.servers.create('Guild')
    await joinWithCode(clock, a, room, c)
    const fans = await a.servers.roles.createRole(room, { name: 'Fans', color: null, bits: 0 })
    await a.servers.roles.assignRole(room, c.node.ik, fans)
    await pump(
      clock,
      async () => a.servers.sumOf(room).members[c.node.ik]?.roles.includes(fans) === true,
      'Cora has Fans',
      1_000
    )
    await c.servers.roles.leave(room)
    await pump(
      clock,
      async () => a.servers.sumOf(room).members[c.node.ik]?.m === 'leave',
      'Cora left',
      1_000
    )
    await joinWithCode(clock, a, room, c)
    await clock.advance(30_000)
    expect(a.servers.sumOf(room).members[c.node.ik]?.roles).toEqual([])
  }, 180_000)

  test('a kick keeps nothing, and a pause by another manager keeps who turned it on', async () => {
    await loadAutomation()
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const c = await makeMember(hub, 'Cora', clock)
    const room = await a.servers.create('Guild')
    await joinWithCode(clock, a, room, b)
    await joinWithCode(clock, a, room, c)
    const managers = await a.servers.roles.createRole(room, {
      name: 'Managers',
      color: null,
      bits: automationManagerBits(RULES_VERSION),
    })
    await a.servers.roles.assignRole(room, b.node.ik, managers)
    const fans = await a.servers.roles.createRole(room, { name: 'Fans', color: null, bits: 0 })
    await a.servers.roles.assignRole(room, c.node.ik, fans)
    await p2pAutomations(a.servers, room).setRoleMemory(true)
    await pump(
      clock,
      async () =>
        (await memorySetter(ctxOf(b.servers), room)) === a.node.ik &&
        b.servers.sumOf(room).members[b.node.ik]?.roles.includes(managers) === true,
      'Bob sees it on and manages automations',
      1_000
    )
    await b.servers.emitter.setAutomationsPaused(room, true)
    await pump(
      clock,
      async () => a.servers.sumOf(room).autoState?.paused === true,
      'Alice sees the pause',
      1_000
    )
    expect(await memorySetter(ctxOf(a.servers), room)).toBe(a.node.ik)
    await b.servers.emitter.setRoleMemory(room, false).catch(() => {})
    await b.servers.emitter.setAutomationsPaused(room, false)
    await pump(
      clock,
      async () => a.servers.sumOf(room).autoState?.paused === false,
      'Alice sees the resume',
      1_000
    )
    expect(await memorySetter(ctxOf(a.servers), room)).toBe(a.node.ik)

    await a.servers.roles.kick(room, c.node.ik)
    await pump(
      clock,
      async () => a.servers.sumOf(room).members[c.node.ik]?.m === 'leave',
      'Cora is out',
      1_000
    )
    expect(await keptRoles(ctxOf(a.servers), room, c.node.ik)).toBeNull()
  }, 240_000)
})
