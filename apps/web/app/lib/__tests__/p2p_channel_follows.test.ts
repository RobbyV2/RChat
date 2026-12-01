import { beforeAll, describe, expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { AclWorld, devOwner } from './p2p_acl_world'
import { jsBuild, loadPerms, wasmBuild } from './helpers/perms'
import { AGREED } from '../p2p/limits'
import { CHANNELS } from '../p2p/acl/rules'
import { ContentView } from '../p2p/acl/visibility'
import { trimContent, type Carried } from '../p2p/acl_room'
import { CARRY_REGISTERS } from '../p2p/server/transfer'
import { intakeContent, validIntake } from '../p2p/channel_follows'

import { Hub, ManualClock } from './p2p_net'
import { joinWithCode, makeMember, pump, restart, stopMember } from './p2p_server_net'
import { Refused } from '../refusal'

beforeAll(() => loadPerms())

describe('channel posting settings', () => {
  test('native and browser builds share the same writer cases', async () => {
    const cases = JSON.parse(
      readFileSync(new URL('../../../../../assets/follow_cases.json', import.meta.url), 'utf8')
    ) as {
      intake: { members: boolean; webhooks: boolean; followed: boolean }
      writer: string
      allowed: boolean
    }[]
    for (const engine of [await wasmBuild(), await jsBuild()]) {
      for (const { intake, writer, allowed } of cases) {
        expect(engine.channel_takes(intake.members, intake.webhooks, intake.followed, writer)).toBe(
          allowed
        )
      }
    }
  })

  test('an authorized setting hides only subsequent member posts in its channel', () => {
    const w = new AclWorld({ model: false, agreed: AGREED })
    w.genesis('O1', ['O'])
    w.channel('O1')
    w.channel('O1', 'other')
    for (const dev of ['A1', 'B1']) {
      w.ok('O1', 'add', { to: devOwner(dev) })
      w.ok(dev, 'join')
    }
    const manager = w.ok('O1', 'role_create', { pos: 3, bits: CHANNELS }).id
    w.ok('O1', 'assign', { to: 'A', role: manager })
    w.act('B1', 'intake', { ch: 'c0', members: false })
    expect(w.state().facts.intake.get('c0')).toBeUndefined()
    const before = w.content('B1', 'msg', { ch: 'c0', body: 'before' })
    w.ok('A1', 'intake', { ch: 'c0', members: false, max: 2, by: 'managers', newer: true })
    const ours = w.content('O1', 'msg', { ch: 'c0', body: 'manager' })
    const theirs = w.content('B1', 'msg', { ch: 'c0', thread: before.id, body: 'reply' })
    const other = w.content('B1', 'msg', { ch: 'other', body: 'other' })
    const on = w.state().facts.intake.get('c0')
    expect(intakeContent(on, 'c0', { max: null })).toEqual({
      ch: 'c0',
      members: false,
      by: 'managers',
      newer: true,
    })
    w.act('A1', 'intake', { ch: 'c0', members: true, max: 51 })
    expect(w.state().facts.intake.get('c0')).toEqual(on)
    w.ok('A1', 'intake', { ch: 'c0', gone: true })
    const after = w.content('B1', 'msg', { ch: 'c0', body: 'after' })
    const compact = [before, ours, theirs, other, after].map(trimContent)
    const view = new ContentView(w.ref.acl, compact)
    expect(compact.map(m => view.hidden(m))).toEqual([
      null,
      { why: 'intake' },
      { why: 'intake' },
      null,
      null,
    ])
  })

  test('carry-over keeps the settings of live channels and future fields', () => {
    const value = { ch: 'c0', members: false, newer: { x: 1 } }
    expect(validIntake(value)).toBe(true)
    expect(validIntake({ ...value, by: 'no' })).toBe(false)
    expect(validIntake({ ...value, unknown: '🦊'.repeat(1030) })).toBe(false)
    const reg = CARRY_REGISTERS.find(r => r.type === 'intake')!
    const old = {
      channels: { c0: {}, c1: {} },
      intake: { c0: value, deleted: {} },
    } as unknown as Carried
    expect(reg.keys(old)).toEqual(['c0'])
    expect(reg.content(old, 'c0', {})).toEqual(value)
    expect(reg.keys({ channels: {} } as unknown as Carried)).toEqual([])
  })
})

test('both devices apply a signed intake change before signing their next message', async () => {
  const hub = new Hub()
  const clock = new ManualClock()
  const a = await makeMember(hub, 'Alice', clock)
  let b = await makeMember(hub, 'Bob', clock)
  try {
    const room = await a.servers.create('Announcements')
    await joinWithCode(clock, a, room, b)
    const ch = a.servers.view(room)!.channels[0].id
    const early = await b.servers.send(room, { ch, body: 'earlier' })
    const denied = await b.servers
      .setChannelIntake(room, ch, { members: false })
      .catch((error: unknown) => error)
    expect(denied instanceof Error).toBe(true)
    await a.servers.setChannelIntake(room, ch, { members: false, max: 3 })
    const closed = () =>
      b.servers.view(room)?.channels.find(c => c.id === ch)?.memberPosts === false
    await pump(clock, closed, 'member sees the posting settings')
    for (const side of [a, b]) {
      const refusal = await side.servers
        .send(room, { ch, body: 'refused' })
        .catch((error: unknown) => error)
      expect(refusal instanceof Refused).toBe(true)
      expect((refusal as Refused).refusal.reason?.control).toBe('member_posts')
    }
    await b.servers.edit(room, early, 'updated earlier')
    await pump(
      clock,
      async () =>
        (await a.servers.loadChannel(room, ch)).messages.some(m => m.body === 'updated earlier'),
      'previous post may be edited'
    )
    stopMember(b)
    b = await restart(hub, b, clock)
    await pump(clock, closed, 'restored posting settings')
    expect(b.servers.view(room)?.channels.find(c => c.id === ch)?.followsMax).toBe(3)
    await a.servers.setChannelIntake(room, ch, { members: true, max: null })
    await pump(
      clock,
      () => b.servers.view(room)?.channels.find(c => c.id === ch)?.memberPosts === true,
      'channel open'
    )
    await b.servers.send(room, { ch, body: 'welcome back' })
  } finally {
    stopMember(a)
    stopMember(b)
  }
})
