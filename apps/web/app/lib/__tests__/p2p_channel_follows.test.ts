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
      intake: {
        intake: { members: boolean; webhooks: boolean; followed: boolean }
        writer: string
        allowed: boolean
      }[]
      publish: { author: boolean; may_send: boolean; moderates: boolean; allowed: boolean }[]
    }
    for (const engine of [await wasmBuild(), await jsBuild()]) {
      for (const { intake, writer, allowed } of cases.intake) {
        expect(engine.channel_takes(intake.members, intake.webhooks, intake.followed, writer)).toBe(
          allowed
        )
      }
      for (const { author, may_send, moderates, allowed } of cases.publish) {
        expect(engine.may_publish(author, may_send, moderates)).toBe(allowed)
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
    const ch = a.servers.views.view(room)!.channels[0].id
    const early = await b.servers.messages.send(room, { ch, body: 'earlier' })
    const denied = await b.servers.emitter
      .setChannelIntake(room, ch, { members: false })
      .catch((error: unknown) => error)
    expect(denied instanceof Error).toBe(true)
    await a.servers.emitter.setChannelIntake(room, ch, { members: false, max: 3 })
    const closed = () =>
      b.servers.views.view(room)?.channels.find(c => c.id === ch)?.memberPosts === false
    await pump(clock, closed, 'member sees the posting settings')
    for (const side of [a, b]) {
      const refusal = await side.servers.messages
        .send(room, { ch, body: 'refused' })
        .catch((error: unknown) => error)
      expect(refusal instanceof Refused).toBe(true)
      expect((refusal as Refused).refusal.reason?.control).toBe('member_posts')
    }
    await b.servers.messages.edit(room, early, 'updated earlier')
    await pump(
      clock,
      async () =>
        (await a.servers.loadChannel(room, ch)).messages.some(m => m.body === 'updated earlier'),
      'previous post may be edited'
    )
    stopMember(b)
    b = await restart(hub, b, clock)
    await pump(clock, closed, 'restored posting settings')
    expect(b.servers.views.view(room)?.channels.find(c => c.id === ch)?.followsMax).toBe(3)
    await a.servers.emitter.setChannelIntake(room, ch, { members: true, max: null })
    await pump(
      clock,
      () => b.servers.views.view(room)?.channels.find(c => c.id === ch)?.memberPosts === true,
      'channel open'
    )
    await b.servers.messages.send(room, { ch, body: 'welcome back' })
  } finally {
    stopMember(a)
    stopMember(b)
  }
})

test('two devices publish and withdraw messages using the signed source settings', async () => {
  const hub = new Hub()
  const clock = new ManualClock()
  const a = await makeMember(hub, 'Alice', clock)
  let ownSite = true
  let b = await makeMember(hub, 'Bob', clock, {
    servers: { ownFeatureChoices: () => ({ following: ownSite }) },
  })
  try {
    const room = await a.servers.create('Town')
    await joinWithCode(clock, a, room, b)
    const ch = a.servers.views.view(room)!.channels[0].id
    const pub = async (member: typeof a, id: string) =>
      (await member.servers.loadChannel(room, ch)).messages.find(m => m.id === id)
    const setting = () => b.servers.views.view(room)?.channels.find(c => c.id === ch)
    const original = await a.servers.messages.send(room, { ch, body: 'The ferry arrives' })
    await a.servers.emitter.setAnnouncement(room, ch, { on: true })
    await pump(
      clock,
      () => setting()?.announcement === true,
      'announcement settings reached the other device'
    )
    await pump(clock, async () => !!(await pub(b, original)), 'original reached the other member')
    const denied = await b.servers.messages.publish(room, original, true).catch((e: unknown) => e)
    expect(denied instanceof Error).toBe(true)
    await a.servers.messages.publish(room, original, true)
    await pump(
      clock,
      async () => (await pub(b, original))?.publishedAt !== undefined,
      'publication reached the other device'
    )
    const bPost = await b.servers.messages.send(room, { ch, body: 'Tomorrow’s timetable' })
    ownSite = false
    const disabled = await b.servers.messages.publish(room, bPost, true).catch((e: unknown) => e)
    expect(disabled instanceof Error && disabled.message.includes('site')).toBe(true)
    expect((await pub(b, bPost))?.publishedAt).toBeUndefined()
    ownSite = true
    await b.servers.messages.publish(room, bPost, true)
    await pump(
      clock,
      async () => (await pub(a, bPost))?.publishedAt !== undefined,
      'member publication reached the moderator'
    )
    await a.servers.messages.publish(room, bPost, false)
    await pump(
      clock,
      async () => (await pub(b, bPost))?.publishedAt === undefined,
      'moderator withdrawal reached the author'
    )
    await b.servers.messages.publish(room, bPost, true)
    await pump(
      clock,
      async () => (await pub(a, bPost))?.publishedAt !== undefined,
      'author published again'
    )
    await a.servers.emitter.setAnnouncement(room, ch, { auto: true })
    await pump(clock, () => setting()?.autoPublish === true, 'auto publish enabled')
    const auto = await b.servers.messages.send(room, { ch, body: 'Sunday service' })
    const reply = await b.servers.messages.send(room, { ch, body: 'Thread reply', thread: auto })
    await pump(
      clock,
      async () => (await pub(a, auto))?.publishedAt !== undefined,
      'automatic publication'
    )
    const rejected = await b.servers.messages.publish(room, reply, true).catch((e: unknown) => e)
    expect(rejected instanceof Error).toBe(true)
    expect(
      (await b.servers.loadThread(room, auto))?.messages.find(m => m.id === reply)?.publishedAt
    ).toBeUndefined()
    await a.servers.emitter.setAnnouncement(room, ch, { on: false })
    await pump(clock, () => setting()?.announcement === false, 'channel went back to ordinary text')
    stopMember(b)
    b = await restart(hub, b, clock)
    await pump(
      clock,
      async () => (await pub(b, auto))?.publishedAt !== undefined,
      'original automatic choice survives restart'
    )
    expect(setting()?.autoPublish).toBe(false)
    expect(typeof (await pub(b, bPost))?.publishedAt).toBe('number')
  } finally {
    stopMember(a)
    stopMember(b)
  }
})
