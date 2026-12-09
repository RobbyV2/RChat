import { afterEach, describe, expect, test } from 'bun:test'
import { consent, NO_RUNS } from '../automation_device'
import { p2pAutomations } from '../automation_source'
import { componentsOf } from '../automation_components'
import { assignBit, P, ROLES } from '../p2p/acl/rules'
import { loadAutomation } from './helpers/automation'
import {
  general,
  Hub,
  joinWithCode,
  makeMember,
  ManualClock,
  pump,
  stopAll,
  type Member,
} from './p2p_server_net'

// Role panels on a P2P server: the manager's device posts the panel of a doc, its buttons from
// the doc's kit, in place of the one it posted before, and a press brings the presser's roles in
// line through the runners.

describe('role panels on the net', () => {
  afterEach(() => stopAll())

  test('a posted panel replaces the last and its button gives its role', async () => {
    await loadAutomation()
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    let bobRuns = NO_RUNS
    const b = await makeMember(hub, 'Bob', clock, { servers: { automations: () => bobRuns } })
    const c = await makeMember(hub, 'Cora', clock)
    const room = await a.servers.create('Guild')
    for (const m of [b, c]) await joinWithCode(clock, a, room, m)
    const mods = await a.servers.roles.createRole(room, {
      name: 'Mods',
      color: null,
      bits: ROLES | assignBit(6) | P.ViewChannel | P.SendMessages,
    })
    await a.servers.roles.assignRole(room, b.node.ik, mods)
    bobRuns = consent(NO_RUNS, room, a.node.ik)
    const fans = await a.servers.roles.createRole(room, { name: 'Fans', color: null, bits: 0 })
    const ch = general(a, room)
    const saved = await p2pAutomations(a.servers, room).create({
      name: 'Roles',
      trigger: { type: 'component', panel: 'roles' },
      actions: [{ aid: 'p', type: 'post_panel', channel: ch, text: 'Pick your roles' }],
      kit: {
        kit: 'role_panel',
        mode: { kind: 'toggle' },
        roles: [{ role: fans, label: 'Fans' }],
        style: 'buttons',
      },
    })
    if (!('ok' in saved)) throw new Error(JSON.stringify(saved.problems))
    const doc = saved.ok.id
    const sees = (m: Member, o: Member) => m.servers.gossip.online(room).has(o.node.ik)
    await pump(
      clock,
      async () =>
        sees(a, b) &&
        (await c.servers.docs.roomDocs(room)).autos.length === 1 &&
        (await b.servers.docs.roomDocs(room)).autos.length === 1,
      'everyone has the doc',
      1_000
    )
    const panels = async (m: Member) =>
      (await m.servers.loadChannel(room, ch, { limit: 10_000 })).messages.filter(
        x => !x.system && x.body === 'Pick your roles'
      )
    await a.servers.presses.postPanel(room, doc)
    await pump(clock, async () => (await panels(c)).length === 1, 'Cora sees the panel', 1_000)
    await clock.advance(5_000)
    await a.servers.presses.postPanel(room, doc)
    await pump(
      clock,
      async () => {
        const shown = await panels(c)
        return shown.length === 1 && shown[0].id !== undefined
      },
      'the second replaces the first',
      1_000
    )
    const [post] = await panels(c)
    const got = await c.servers.presses.panelOf(room, post.id)
    const rows = componentsOf(got?.components)
    expect(rows.map(r => r.map(x => x.cid))).toEqual([['role-0']])
    await clock.advance(30_000)
    await c.servers.press(room, post.id, 'role-0')
    await pump(
      clock,
      async () => a.servers.sumOf(room).members[c.node.ik]?.roles.includes(fans) === true,
      'the button gives its role',
      1_000
    )
  }, 180_000)
})
