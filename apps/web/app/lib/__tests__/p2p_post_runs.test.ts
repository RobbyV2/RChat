import { afterEach, describe, expect, test } from 'bun:test'
import { consent, NO_RUNS } from '../automation_device'
import { p2pAutomations, p2pOnboarding, type OnboardingConfig } from '../automation_source'
import { automationManagerBits, ROLES, SERVER } from '../p2p/acl/rules'
import { runGate } from '../p2p/member_gate'
import { calendar, rendersLocally, slotOf } from '../p2p/server/post_runs'
import { send } from '../p2p/server/messages'
import { carry } from '../p2p/server/runner'
import type { ServerCtx } from '../p2p/server/context'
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

// The posts runners make for a P2P server's automations, how readers collapse and name them,
// and the welcome messages every reader shows by itself.

const greeter = {
  name: 'Greeter',
  trigger: { type: 'message_sent' },
  conditions: [{ type: 'keywords', list: ['hello'] }],
  actions: [{ aid: 'r', type: 'reply', text: 'Thanks {member} in {channel} for {message.link}' }],
}

const welcomeIn = (ch: string) => ({
  name: 'Welcome',
  trigger: { type: 'member_admitted' },
  actions: [
    {
      aid: 'w',
      type: 'send_message',
      channel: { channel: ch },
      text: 'Welcome {member}, member {count}',
    },
  ],
})
const welcome = welcomeIn('c1')

describe('what runners post', () => {
  test('the date and time in a template follow the event across daylight saving', () => {
    expect(calendar('America/New_York', 0)).toEqual({ date: '1969-12-31', time: '19:00' })
    expect(calendar('America/New_York', 1710053999)).toEqual({ date: '2024-03-10', time: '01:59' })
    expect(calendar('America/New_York', 1710054000)).toEqual({ date: '2024-03-10', time: '03:00' })
    expect(calendar(undefined, 0)).toEqual({ date: '1970-01-01', time: '00:00' })
    expect(calendar('UTC', Number.MAX_SAFE_INTEGER)).toEqual({})
  })

  test('messages, replies, thread starts, reactions and pins are posts; a welcome is shown, not posted', async () => {
    await loadAutomation()
    for (const kind of ['send_message', 'reply', 'start_thread', 'react', 'pin'])
      expect(carry(kind)).toBe('post')
    expect(carry('notify')).toBe('not_built')
    expect(rendersLocally(welcome)).toBe(true)
    expect(rendersLocally({ ...welcome, conditions: [{ type: 'is_reply' }] })).toBe(false)
    expect(rendersLocally({ ...welcome, trigger: { type: 'member_joined' } })).toBe(false)
    expect(rendersLocally(greeter)).toBe(false)
    expect(slotOf('d1', 'message_sent\nm9', 'r')).toBe('d1:m9:r')
  })
})

const replies = async (m: Member, room: string, ch: string) =>
  (await m.servers.loadChannel(room, ch, { limit: 10_000 })).messages.filter(
    x => !x.system && x.body.startsWith('Thanks')
  )

describe('runner posts on the net', () => {
  afterEach(() => stopAll())

  test('two runners post once, readers keep the first of a slot, and a forged slot is its poster own', async () => {
    await loadAutomation()
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    let bobRuns = NO_RUNS
    const b = await makeMember(hub, 'Bob', clock, { servers: { automations: () => bobRuns } })
    const c = await makeMember(hub, 'Cora', clock)
    const room = await a.servers.create('Guild')
    for (const m of [b, c]) await joinWithCode(clock, a, room, m)
    const mods = await a.servers.roles.createRole(room, { name: 'Mods', color: null, bits: ROLES })
    await a.servers.roles.assignRole(room, b.node.ik, mods)
    bobRuns = consent(NO_RUNS, room, a.node.ik)
    const saved = await p2pAutomations(a.servers, room).create(greeter)
    if (!('ok' in saved)) throw new Error('not saved')
    const ch = general(a, room)
    await pump(
      clock,
      async () =>
        (await b.servers.docs.roomDocs(room)).autos.length === 1 &&
        (await c.servers.docs.roomDocs(room)).autos.length === 1 &&
        b.servers.sumOf(room).members[b.node.ik]?.roles.includes(mods) === true,
      'everyone has the doc',
      1_000
    )
    await c.servers.messages.send(room, { ch, body: 'hello there' })
    await pump(clock, async () => (await replies(c, room, ch)).length > 0, 'a reply shows', 1_000)
    await clock.advance(30_000)
    await pump(clock, () => true, 'the second turn passes', 10)
    for (const m of [a, b, c]) {
      const shown = await replies(m, room, ch)
      expect(shown.length).toBe(1)
      expect(shown[0].auto).toBe('Greeter')
      expect(shown[0].autoId).toBe(saved.ok.id)
      expect(shown[0].body).toContain('Cora')
    }
    const first = (await replies(c, room, ch))[0]
    const asked = (await c.servers.loadChannel(room, ch, { limit: 10_000 })).messages.find(
      x => x.body === 'hello there'
    )
    expect(first.reply?.id).toBe(asked?.id)
    expect(first.body).toContain(`[Channel](/p/#/${room}/${ch}/)`)
    expect(first.body).toContain(`[Message](/p/#/${room}/${ch}/${asked?.id}/)`)
    const slot = slotOf(saved.ok.id, `message_sent\n${asked?.id}`, 'r')
    await send(b.servers as unknown as ServerCtx, room, {
      ch,
      body: 'Thanks again',
      reply: asked?.id,
      auto: { via: saved.ok.id, slot },
    })
    await send(c.servers as unknown as ServerCtx, room, {
      ch,
      body: 'Thanks from me',
      reply: asked?.id,
      auto: { via: saved.ok.id, slot },
    })
    await pump(
      clock,
      async () =>
        (await a.servers.loadChannel(room, ch, { limit: 10_000 })).messages.some(
          x => x.body === 'Thanks from me'
        ),
      'the copies arrive',
      1_000
    )
    const shown = await replies(a, room, ch)
    expect(shown.map(x => x.body).sort()).toEqual([first.body, 'Thanks from me'].sort())
    expect(shown.find(x => x.body === first.body)?.auto).toBe('Greeter')
    expect(shown.find(x => x.body === 'Thanks from me')?.auto).toBeUndefined()
    expect(shown.find(x => x.body === 'Thanks from me')?.autoId).toBeUndefined()
  }, 120_000)
})

const onboarding = (role: string, lobby: string): OnboardingConfig => ({
  enabled: true,
  member_role: role,
  waiting_room: [lobby],
  pending_view: 'waiting_room',
  rules: { version: 0, intro: '', items: [] },
  questions: [],
})

describe('welcome messages every reader shows', () => {
  afterEach(() => stopAll())

  test('a Member assign shows the welcome, the gate and a doc whose author lost the right show none', async () => {
    await loadAutomation()
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const c = await makeMember(hub, 'Cora', clock)
    const d = await makeMember(hub, 'Dan', clock)
    const room = await a.servers.create('Guild')
    for (const m of [b, c]) await joinWithCode(clock, a, room, m)
    const mods = await a.servers.roles.createRole(room, {
      name: 'Mods',
      color: null,
      bits: SERVER | automationManagerBits(a.servers.sumOf(room).rules),
    })
    await a.servers.roles.assignRole(room, b.node.ik, mods)
    const lobby = general(a, room)
    const gate = await runGate(
      a.servers,
      room,
      { role: null, name: 'Member', waitingRooms: [lobby], talk: false },
      10
    )
    expect(gate.done).toBe(true)
    const config = await p2pOnboarding(a.servers, room).save(onboarding(gate.role, lobby))
    expect('ok' in config).toBe(true)
    await pump(
      clock,
      () => b.servers.sumOf(room).members[b.node.ik]?.roles.includes(mods) === true,
      'Bob holds Mods',
      1_000
    )
    const saved = await p2pAutomations(b.servers, room).create(welcomeIn(lobby))
    if (!('ok' in saved)) throw new Error(JSON.stringify(saved))
    await pump(
      clock,
      async () => (await a.servers.docs.roomDocs(room)).autos.length === 1,
      'Alice has the doc',
      1_000
    )
    const ch = lobby
    await joinWithCode(clock, a, room, d)
    await a.servers.roles.assignRole(room, d.node.ik, gate.role)
    await a.servers.roles.assignRole(room, d.node.ik, gate.role).catch(() => null)
    const rows = async (m: Member) =>
      (await m.servers.loadChannel(room, ch, { limit: 10_000 })).messages.filter(
        x => x.system?.kind === 'automation'
      )
    await pump(clock, async () => (await rows(a)).length > 0, 'the welcome shows', 1_000)
    const shown = await rows(a)
    expect(shown.length).toBe(1)
    expect(shown[0].system).toMatchObject({ ik: b.node.ik, auto: 'Welcome' })
    expect(shown[0].autoId).toBe(saved.ok.id)
    const wj = '\u2060'
    expect(shown[0].body).toBe(`Welcome ${wj}Dan${wj}, member ${wj}4${wj}`)
    await a.servers.roles.revokeRole(room, b.node.ik, mods)
    await pump(clock, async () => (await rows(a)).length === 0, 'the welcome stops showing', 1_000)
  }, 120_000)
})
