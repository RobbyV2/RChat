import { afterEach, describe, expect, test } from 'bun:test'
import { consent, NO_RUNS } from '../automation_device'
import { componentPress } from '../automation'
import { p2pAutomations } from '../automation_source'
import { assignBit, P, ROLES } from '../p2p/acl/rules'
import { pressOf } from '../p2p/server/press_runs'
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

// Presses on the buttons and menus of runner posts: a role press carries the want, the runners
// bring the presser's roles to their latest press once it has stood, and a run press runs the
// docs whose component trigger names the component.

const panelDoc = (ch: string, fans: string) => ({
  name: 'Roles',
  trigger: { type: 'message_sent' },
  conditions: [{ type: 'keywords', list: ['panel'] }],
  actions: [
    {
      aid: 'p',
      type: 'send_message',
      channel: { channel: ch },
      text: 'Pick',
      components: [
        [
          { type: 'button', cid: 'fans', label: 'Fans', do: 'role', role: fans },
          { type: 'button', cid: 'go', label: 'Go', do: 'run' },
          { type: 'button', cid: 'web', label: 'Web', do: 'link', url: 'https://example.com' },
        ],
      ],
    },
  ],
})

const onGo = (ch: string) => ({
  name: 'Go',
  trigger: { type: 'component', panel: 'go' },
  actions: [{ aid: 's', type: 'send_message', channel: { channel: ch }, text: 'Going {member}' }],
})

describe('what a press is', () => {
  test('a press is read at the edge and resolved by the shared rules', async () => {
    await loadAutomation()
    expect(pressOf({ target: 'm1', cid: 'fans', want: 'on' })).toEqual({
      target: 'm1',
      cid: 'fans',
      want: 'on',
    })
    expect(pressOf({ target: 'm1', cid: 'pick', want: ['r1'], values: ['a'], more: 1 })).toEqual({
      target: 'm1',
      cid: 'pick',
      want: ['r1'],
      values: ['a'],
    })
    for (const bad of [
      { cid: 'x' },
      { target: 'm1', cid: '' },
      { target: 'm1', cid: 'x', want: 'maybe' },
    ])
      expect(pressOf(bad)).toBeNull()
    const body = panelDoc('c1', 'r1')
    expect(componentPress(body, 'p', 'fans', [], [])).toMatchObject({
      pressed: { kind: 'roles', change: { add: ['r1'], remove: [] }, panel: ['r1'], role: 'r1' },
      want: 'on',
    })
    expect(componentPress(body, 'p', 'fans', [], ['r1']).want).toBe('off')
    expect(componentPress(body, 'p', 'go', [], []).pressed).toEqual({ kind: 'run', values: [] })
    expect(componentPress(body, 'p', 'web', [], []).pressed.kind).toBe('client')
    expect(componentPress(body, 'p', 'nope', [], []).pressed.kind).toBe('missing')
    expect(componentPress(body, 'x', 'fans', [], []).pressed.kind).toBe('missing')
  })
})

describe('presses on the net', () => {
  afterEach(() => stopAll())

  const setup = async () => {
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
    const automations = p2pAutomations(a.servers, room)
    for (const doc of [panelDoc(ch, fans), onGo(ch)]) {
      const saved = await automations.create(doc)
      if (!('ok' in saved)) throw new Error('not saved')
    }
    const sees = (m: Member, o: Member) => m.servers.gossip.online(room).has(o.node.ik)
    await pump(
      clock,
      async () =>
        sees(a, b) &&
        sees(b, a) &&
        (await b.servers.docs.roomDocs(room)).autos.length === 2 &&
        (await c.servers.docs.roomDocs(room)).autos.length === 2 &&
        b.servers.sumOf(room).members[b.node.ik]?.roles.includes(mods) === true,
      'everyone has the docs',
      1_000
    )
    await c.servers.messages.send(room, { ch, body: 'panel please' })
    const panelOf = async (m: Member) =>
      (await m.servers.loadChannel(room, ch, { limit: 10_000 })).messages.find(
        x => !x.system && x.body === 'Pick'
      )
    await pump(clock, async () => !!(await panelOf(c)), 'the panel is posted', 1_000)
    await clock.advance(30_000)
    await pump(clock, () => true, 'the second turn passes', 10)
    const target = (await panelOf(c))?.id as string
    const has = (m: Member) =>
      m.servers.sumOf(room).members[c.node.ik]?.roles.includes(fans) === true
    const ops = async (m: Member, t: string) =>
      ((await m.servers.modlog.moderationLog(room, null))?.events ?? []).filter(e => e.t === t)
    return { clock, a, b, c, room, ch, fans, target, has, ops }
  }

  test('a role press is carried out once by one of two runners, and the latest of a burst wins', async () => {
    const { clock, a, b, c, room, target, has, ops } = await setup()
    expect(await c.servers.press(room, target, 'web')).toEqual({ kind: 'client' })
    expect(await c.servers.press(room, target, 'nope')).toEqual({ kind: 'missing' })
    expect(await c.servers.press(room, target, 'fans')).toEqual({ kind: 'roles', want: 'on' })
    await clock.advance(1_000)
    await pump(clock, () => true, 'the press has not stood yet', 10)
    expect(has(a)).toBe(false)
    await pump(clock, () => has(a) && has(b) && has(c), 'Cora has Fans', 1_000)
    await clock.advance(30_000)
    await pump(clock, () => true, 'the second turn passes', 10)
    const given = (await ops(a, 'assign')).filter(e => e.c.to === c.node.ik)
    expect(given.length).toBe(1)
    expect(typeof (given[0].c.via as { press?: string } | undefined)?.press).toBe('string')

    expect(await c.servers.press(room, target, 'fans')).toEqual({ kind: 'roles', want: 'off' })
    await clock.advance(200)
    await c.servers.press(room, target, 'fans').catch(() => null)
    await clock.advance(200)
    const last = await c.servers.press(room, target, 'fans')
    expect(last.kind).toBe('roles')
    await pump(clock, () => true, 'the burst settles', 10)
    await clock.advance(5_000)
    await pump(clock, () => true, 'the latest press stands', 10)
    await clock.advance(30_000)
    await pump(clock, () => true, 'the second turn passes', 10)
    const revoked = (await ops(a, 'revoke')).filter(e => e.c.to === c.node.ik)
    expect(revoked.length).toBe(1)
    expect(has(a) || has(c)).toBe(false)
  }, 240_000)

  test('a run press runs the doc whose component trigger names the component', async () => {
    const { clock, a, c, room, ch, target } = await setup()
    expect(await c.servers.press(room, target, 'go')).toEqual({ kind: 'run' })
    const going = async (m: Member) =>
      (await m.servers.loadChannel(room, ch, { limit: 10_000 })).messages.filter(
        x => !x.system && x.body.startsWith('Going')
      )
    await pump(clock, async () => (await going(c)).length > 0, 'the run posts', 1_000)
    await clock.advance(30_000)
    await pump(clock, () => true, 'the second turn passes', 10)
    for (const m of [a, c]) {
      const shown = await going(m)
      expect(shown.length).toBe(1)
      expect(shown[0].body).toContain('Cora')
      expect(shown[0].auto).toBe('Go')
    }
  }, 240_000)
})
