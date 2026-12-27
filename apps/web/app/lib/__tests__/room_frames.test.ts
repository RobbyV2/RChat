import { afterEach, describe, expect, test } from 'bun:test'
import type { AclContent } from '../p2p/acl/rules'
import type { Carried } from '../p2p/acl_room'
import { emptySummary } from '../p2p/acl/summary'
import { startBridge } from '../p2p/bridge/bridge'
import { p2pOnboarding } from '../automation_source'
import { runGate } from '../p2p/member_gate'
import { joinAnswers } from '../onboarding_steps'
import type { FrameOnboarding } from '../widgets'
import type { VisitFrame, VisitMessage } from '../p2p/bridge/visits'
import { actParts, effectHolds } from '../p2p/flows'
import {
  FRAMES_PER_ROOM,
  frameLinksOf,
  frameOf,
  frameOrigin,
  keptFrames,
  validFrame,
} from '../p2p/room_frames'
import { onFrameKeys } from '../p2p/server/room_frames'
import type { ServerCtx } from '../p2p/server/context'
import { CARRY_REGISTERS } from '../p2p/server/transfer'
import { RESIGN_ACL } from '../p2p/server/types'
import type { Session } from '../p2p/session'
import { P } from '../p2p/state'
import type { Strike } from '../p2p/strike'
import { FakeRelay } from './bridge_relay'
import { own } from './helpers/fixture'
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

const SITE = 'https://site.example'
const OTHER = 'https://other.example'
const LINK_ID = 'r' + 'a'.repeat(32)
const KEY = 'b'.repeat(64)

const refusal = (run: Promise<unknown>) =>
  run.then(
    () => null,
    (e: unknown) => (e instanceof Error ? e.message : String(e))
  )

describe('the frame record of a room', () => {
  const whole = {
    id: 'f1',
    ch: 'c1',
    mode: 'public_read' as const,
    on: true,
    composer: false,
    origins: [SITE],
    rev: 0,
  }

  test('a record names a channel, who it is shown to and the pages that may show it', () => {
    expect(validFrame(whole)).toBe(true)
    expect(frameOf(whole)).toEqual(whole)
    expect(
      frameOf({ ...whole, later: 1, origins: [`${OTHER}/`, 'https://SITE.example', SITE] })
    ).toEqual({ ...whole, origins: [OTHER, SITE] })
    expect(frameOf({ ...whole, gone: true })).toBeNull()
    expect(validFrame({ id: 'f1', gone: true })).toBe(true)
    expect(frameOf({ ...whole, mode: 'read_link', origins: [SITE] })?.mode).toBe('read_link')
    for (const bad of [
      { ...whole, id: '' },
      { ...whole, id: 'x'.repeat(65) },
      { ...whole, ch: 5 },
      { ...whole, mode: 'members' },
      { ...whole, mode: 'later' },
      { ...whole, on: 'yes' },
      { ...whole, composer: 1 },
      { ...whole, origins: ['https://site.example/path'] },
      { ...whole, origins: ['ftp://site.example'] },
      { ...whole, origins: Array.from({ length: 21 }, (_, n) => `https://s${n}.example`) },
      { ...whole, rev: -1 },
      { ...whole, rev: 1.5 },
      { ...whole, mode: 'read_link', origins: [] },
      { ...whole, gone: 'yes' },
      { ...whole, pad: 'x'.repeat(4096) },
    ])
      expect([bad, validFrame(bad)]).toEqual([bad, false])
    expect(frameOf(undefined)).toBeNull()
    expect(frameOrigin('https://site.example:8443')).toBe('https://site.example:8443')
    expect(frameOrigin('https://user@site.example')).toBeNull()
  })

  test('a room keeps 50 frames, the oldest first', () => {
    const write = (n: number) => ({
      id: `e${String(n).padStart(4, '0')}`,
      ts: n,
      c: { id: `f${n}` },
    })
    const kept = keptFrames(Array.from({ length: 80 }, (_, n) => write(n)))
    expect(kept.size).toBe(FRAMES_PER_ROOM)
    expect(kept.has('f0') && kept.has('f49') && !kept.has('f50')).toBe(true)
  })

  test('links the bridge gives are read field by field', () => {
    expect(
      frameLinksOf([
        { frame: 'f1', id: LINK_ID },
        { frame: 'f2', id: LINK_ID, key: KEY },
        { frame: 'f3', id: LINK_ID, key: 'short' },
        { frame: 'f4', id: 'a'.repeat(32) },
        { frame: '', id: LINK_ID },
        'f5',
        null,
      ])
    ).toEqual([
      { frame: 'f1', id: LINK_ID },
      { frame: 'f2', id: LINK_ID, key: KEY },
      { frame: 'f3', id: LINK_ID },
    ])
    expect(frameLinksOf({ frame: 'f1' })).toEqual([])
  })

  test('it is signed again after a lost device, named in the list of changes, and carried', () => {
    expect(RESIGN_ACL).toContain('frame')
    const s = { ...emptySummary(), frames: { f1: whole as unknown as AclContent } }
    expect(effectHolds('frame', whole, 'x', 'me', s, 0)).toBe(true)
    expect(effectHolds('frame', { ...whole, on: false }, 'x', 'me', s, 0)).toBe(false)
    expect(effectHolds('frame', { id: 'f9', gone: true }, 'x', 'me', s, 0)).toBe(true)
    expect(actParts('frame')).toEqual({ act: 'Change a frame' })
    const entry = CARRY_REGISTERS.find(r => r.type === 'frame')!
    const carried = {
      channels: { c1: {} },
      frames: { f1: { ...whole, extra: 2 }, f2: { ...whole, id: 'f2', ch: 'gone' } },
    } as unknown as Carried
    expect(entry.keys(carried)).toEqual(['f1'])
    expect(entry.content(carried, 'f1', {})).toEqual({ ...whole, extra: 2 })
    expect(entry.step('f1')).toBe('frame-f1')
  })
})

describe('asking a bridge for the links of frames', () => {
  const asker = () => {
    const strikes: Strike[] = []
    const sent: Record<string, unknown>[] = []
    const session = {
      remote: { ik: 'bob' },
      strike: (s: Strike) => void strikes.push(s),
      send: async (m: Record<string, unknown>) => void sent.push(m),
    } as unknown as Session
    return { session, strikes, sent }
  }
  const ctx = (perms: number, held: boolean, joined = true) => {
    const sum = {
      ...emptySummary(),
      members: { bob: { m: 'join', perms } },
      frames: {
        f1: {
          id: 'f1',
          ch: 'c1',
          mode: 'public_read',
          on: true,
          composer: false,
          origins: [],
          rev: 0,
        },
      },
    }
    return {
      deps: {
        frameLinks: () =>
          held
            ? [
                { frame: 'f1', id: LINK_ID },
                { frame: 'old', id: LINK_ID },
              ]
            : null,
      },
      myMembership: () => (joined ? 'join' : 'leave'),
      sumOf: () => sum,
    } as unknown as ServerCtx
  }
  const flush = () => new Promise(resolve => setTimeout(resolve, 0))

  test('a manager gets the links of the frames the room has now', async () => {
    const { session, strikes, sent } = asker()
    onFrameKeys(ctx(P.ManageServer, true), { t: 'wbkey', room: 'r' }, session)
    await flush()
    expect(sent).toEqual([
      { t: 'wbkeyed', room: 'r', ok: true, frames: [{ frame: 'f1', id: LINK_ID }] },
    ])
    expect(strikes).toEqual([])
  })

  test('someone without Manage server gets nothing and one strike for each ask', async () => {
    const { session, strikes, sent } = asker()
    onFrameKeys(ctx(P.SendMessages, true), { t: 'wbkey', room: 'r' }, session)
    await flush()
    expect(sent).toEqual([{ t: 'wbkeyed', room: 'r', ok: false }])
    expect(strikes.map(s => [s.kind, s.what])).toEqual([['unentitled', 'wbkey']])
  })

  test('a bridge with no links yet, or out of the room, answers no without a strike', async () => {
    for (const [held, joined] of [
      [false, true],
      [true, false],
    ]) {
      const { session, strikes, sent } = asker()
      onFrameKeys(ctx(P.ManageServer, held, joined), { t: 'wbkey', room: 'r' }, session)
      await flush()
      expect(sent).toEqual([{ t: 'wbkeyed', room: 'r', ok: false }])
      expect(strikes).toEqual([])
    }
  })

  test('an ask without a room, or too many asks, earn a strike', async () => {
    const { session, strikes } = asker()
    onFrameKeys(ctx(P.ManageServer, true), { t: 'wbkey', later: 1 }, session)
    expect(strikes.map(s => s.kind)).toEqual(['malformed'])
    for (let i = 0; i < 61; i++)
      onFrameKeys(ctx(P.ManageServer, true), { t: 'wbkey', room: 'r' }, session)
    expect(strikes.map(s => s.kind)).toEqual(['malformed', 'volume'])
  })
})

describe('frames between devices', () => {
  test('only Manage server writes a frame; everyone reads it; a forged one costs nothing', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const room = await a.servers.create('Club')
    await joinWithCode(clock, a, room, b)
    const ch = general(a, room)
    const voice = (await a.servers.addChannel(room, 'lounge', { kind: 'voice' })) as string
    const framesOf = (m: typeof a) => m.servers.views.view(room)?.frames ?? []
    const change = { ch, mode: 'public_read' as const, on: true, composer: false, origins: [SITE] }

    expect(await refusal(b.servers.frames.saveFrame(room, null, change))).toBe(
      'Needs the Manage server permission'
    )
    expect(await refusal(a.servers.frames.saveFrame(room, null, { ...change, ch: voice }))).toBe(
      'Choose a channel of the right kind'
    )
    expect(
      await refusal(a.servers.frames.saveFrame(room, null, { ...change, mode: 'voice' }))
    ).toBe('Choose a channel of the right kind')
    expect(
      await refusal(
        a.servers.frames.saveFrame(room, null, { ...change, mode: 'read_link', origins: [] })
      )
    ).toBe('Set at least one allowed origin for this widget')
    expect(
      await refusal(
        a.servers.frames.saveFrame(room, null, { ...change, origins: ['site.example'] })
      )
    ).not.toBeNull()

    const id = await a.servers.frames.saveFrame(room, null, change)
    await pump(clock, () => framesOf(b).length === 1, 'Bob reads the frame')
    expect(framesOf(b)[0]).toEqual({ id, ...change, rev: 0 })

    await a.servers.frames.saveFrame(room, id, { ...change, mode: 'read_link', renew: true })
    await pump(clock, () => framesOf(b)[0]?.rev === 1, 'a new link raises rev')
    expect(framesOf(b)[0].mode).toBe('read_link')

    const forged = await signed(b, room, 'frame', { ...change, id, origins: [OTHER], rev: 0 })
    expect(await deliver(a, room, forged.wire, clock.now())).toBe('new')
    expect(framesOf(a)[0].origins).toEqual([SITE])
    for (const l of a.servers.sync.linksOf(room)) expect(l.session.strikes).toBe(0)

    await a.servers.frames.saveFrame(room, id, { remove: true })
    await pump(clock, () => framesOf(b).length === 0, 'the frame is gone for Bob')
    expect(await refusal(a.servers.frames.saveFrame(room, id, change))).toBe('That frame is gone')
  }, 120_000)
})

let seq = 0

describe('frames through the bridge', () => {
  const world = async () => {
    const hub = new Hub()
    const clock = new ManualClock()
    const relay = new FakeRelay()
    const member = (name: string) =>
      makeMember(hub, name, clock, { node: { transport: relay.member(hub.transport()) } })
    const bridge = own(
      await startBridge({ open: relay.open, clock, db: `frames-${seq++}-${Math.random()}` }),
      b => b.stop()
    )
    await pump(
      clock,
      () => relay.hello !== null && relay.rooms !== null,
      'the bridge said hello',
      50
    )
    const owner = await member('Owner')
    const room = await owner.servers.create('Book club')
    await pump(clock, () => owner.servers.myMembership(room) === 'join', 'the room exists', 50)
    await owner.servers.emitter.setVisitors(room, { publish: bridge.parts.node.ik })
    let reply: Record<string, unknown> | null = null
    void relay.join(await owner.servers.issueCode(room, 3_600_000)).then(r => {
      reply = r
    })
    await pump(clock, () => reply !== null, 'the bridge answered', 1_000, 60_000)
    await bridge.rooms.settled()
    await pump(clock, () => relay.rooms?.length === 1, 'the room is reported')
    const asked = async <T>(what: 'frame' | 'frame_page', frame: string) => {
      let got: { data: unknown } | null = null
      void relay.ask(what, room, { frame }).then(data => {
        got = { data }
      })
      await pump(clock, () => got !== null, 'the bridge answered the question', 50)
      return (got as unknown as { data: T | null }).data
    }
    const reported = () =>
      relay.said.filter(m => m.op === 'frames' && m.room === room).at(-1)?.frames as
        { id: string }[] | undefined
    return { clock, relay, member, bridge, owner, room, asked, reported }
  }

  test('Quick join carries public steps to one person and never admits the bridge', async () => {
    const { clock, member, bridge, owner, room, asked } = await world()
    const ch = general(owner, room)
    await owner.servers.emitter.setJoinMode(room, 'name', undefined, true)
    await owner.servers.emitter.setVisitors(room, { read: true, chat: true })
    const frame = await owner.servers.frames.saveFrame(room, null, {
      ch,
      mode: 'public_chat',
      on: true,
      composer: true,
      origins: [SITE],
    })
    const gate = await runGate(
      owner.servers,
      room,
      {
        role: null,
        name: 'Member',
        waitingRooms: [ch],
        talk: false,
      },
      10
    )
    const saved = await p2pOnboarding(owner.servers, room).save({
      enabled: true,
      member_role: gate.role,
      pending_view: 'waiting_room',
      waiting_room: [ch],
      rules: { items: [{ id: 'one', text: 'Be kind' }] },
      questions: [
        {
          id: 'why',
          title: 'What interests you?',
          required: true,
          options: [{ id: 'art', label: 'Art', channels: [ch] }],
        },
        { id: 'later', title: 'Later', when: 'after', options: [{ id: 'o', label: 'Other' }] },
      ],
    })
    expect('ok' in saved).toBe(true)
    const read = async () =>
      (await asked<{ onboarding?: FrameOnboarding }>('frame', frame))?.onboarding
    await pump(
      clock,
      async () => (await read())?.questions.length === 1,
      'the bridge shows the public steps'
    )
    const setup = (await read())!
    expect(setup.room).toBe(room)
    expect(setup.questions[0].options?.[0].channels).toEqual([])
    const answer = joinAnswers(setup, true, { why: ['art'] })!
    expect(answer).toEqual({ rules_version: 1, answers: { why: ['art'] } })
    // Even a bridge running the regular admission client cannot collect Member.
    void bridge.parts.servers.admission.answer(room, answer.rules_version, answer.answers)
    const visitor = await member('Reader')
    await joinWithCode(clock, owner, room, visitor)
    await pump(
      clock,
      async () => (await visitor.servers.admission.myAdmission(room)).state === 'pending',
      'only the reader waits'
    )
    void visitor.servers.admission.answer(room, answer.rules_version, answer.answers)
    await pump(
      clock,
      () => owner.servers.sumOf(room).members[visitor.node.ik]?.roles.includes(gate.role) === true,
      'the reader is admitted'
    )
    expect(owner.servers.sumOf(room).members[bridge.parts.node.ik].roles).not.toContain(gate.role)
    await owner.servers.emitter.setJoinMode(room, 'invite')
    await pump(clock, async () => !(await read()), 'the unlisted room stops offering quick join')
  }, 120_000)

  test('a forum frame shows a resolved post and its replies only through that frame', async () => {
    const { clock, relay, owner, room, asked, bridge } = await world()
    const ch = await owner.servers.addChannel(room, 'Questions', { kind: 'forum' })
    await owner.servers.emitter.setVisitors(room, { read: true, chat: true })
    const id = await owner.servers.frames.saveFrame(room, null, {
      ch,
      mode: 'public_read',
      on: true,
      composer: true,
      origins: [SITE],
    })
    const post = await owner.servers.messages.send(room, {
      ch,
      body: 'First message',
      forum: { title: 'The first title', ptype: 'discussion', tags: [] },
    })
    const latest = await owner.servers.messages.send(room, {
      ch,
      body: 'Second message',
      forum: { title: 'The second title', ptype: 'discussion', tags: [] },
    })
    await clock.advance(1000)
    await owner.servers.messages.send(room, { ch, body: 'I have an answer', thread: post })
    await pump(
      clock,
      async () => {
        const page = await bridge.visits.frameForum(room, id, ch)
        return page?.posts.some(row => row.reply_count === 1) ?? false
      },
      'forum, opening messages and reply reach the bridge',
      1000
    )
    const info = await asked<VisitFrame>('frame', id)
    expect(info?.kind).toBe('forum')
    expect(info?.send).toBe(false)
    expect(info?.composer).toBe(false)
    expect(await asked('frame_page', id)).toBeNull()
    const get = async (channel: string, selected?: string) => {
      let got: unknown
      void relay.ask('frame_forum', room, { frame: id, ch: channel, post: selected }).then(data => {
        got = data
      })
      await pump(clock, () => got !== undefined, 'forum frame answered', 50)
      return got as Awaited<ReturnType<typeof bridge.visits.frameForum>>
    }
    const list = await get(ch)
    expect(list?.posts.map(p => p.id)).toEqual([post, latest])
    expect(list?.messages).toEqual([])
    const detail = await get(ch, post)
    expect(detail?.posts.map(p => p.title)).toEqual(['The first title'])
    expect(detail?.messages.map(m => m.content)).toEqual(['First message', 'I have an answer'])
    expect(await get(general(owner, room), post)).toBeNull()
    await owner.servers.frames.saveFrame(room, id, { remove: true })
    await pump(clock, () => !bridge.visits.frame(room, id), 'forum frame revoked')
    expect(await get(ch, post)).toBeNull()
  }, 60_000)

  test('the bridge reports the frames, answers for them and gives managers their links', async () => {
    const { clock, relay, member, bridge, owner, room, asked, reported } = await world()
    const ch = general(owner, room)
    const staff = (await owner.servers.addChannel(room, 'staff', { restrictView: true })) as string
    const shut = (await owner.servers.addChannel(room, 'shut', { restrictView: true })) as string
    // A read link shows a channel only the bridge itself views.
    await owner.servers.setOverwrite(room, staff, `u:${bridge.parts.node.ik}`, P.ViewChannel, 0)
    const pub = await owner.servers.frames.saveFrame(room, null, {
      ch,
      mode: 'public_read',
      on: true,
      composer: false,
      origins: [],
    })
    const link = await owner.servers.frames.saveFrame(room, null, {
      ch: staff,
      mode: 'read_link',
      on: true,
      composer: false,
      origins: [SITE],
    })
    const unseen = await owner.servers.frames.saveFrame(room, null, {
      ch: shut,
      mode: 'read_link',
      on: true,
      composer: false,
      origins: [SITE],
    })
    await pump(clock, () => reported()?.length === 3, 'the frames are reported')
    expect(
      reported()!
        .map(f => f.id)
        .sort()
    ).toEqual([pub, link, unseen].sort())

    expect(await asked('frame', pub)).toBeNull()
    expect(await asked('frame', unseen)).toBeNull()
    await pump(clock, async () => (await asked('frame', link)) !== null, 'the bridge views staff')
    expect(await asked<VisitFrame>('frame', link)).toEqual({
      ch: staff,
      name: 'staff',
      kind: 'text',
      sensitive: false,
      mode: 'read_link',
      composer: false,
      send: false,
    })
    await owner.servers.messages.send(room, { ch: staff, body: 'staff only, damn' })
    await pump(
      clock,
      async () =>
        ((await asked<{ messages: VisitMessage[] }>('frame_page', link))?.messages.length ?? 0) ===
        1,
      'the read link pages its channel'
    )
    expect(
      (await asked<{ messages: VisitMessage[] }>('frame_page', link))!.messages[0].content
    ).toBe('staff only, damn')

    await owner.servers.emitter.setVisitors(room, { read: true })
    await pump(clock, async () => (await asked('frame', pub)) !== null, 'reading opens the frame')
    expect(await asked('frame', staff)).toBeNull()

    relay.tell({
      op: 'framed',
      room,
      frames: [
        { frame: pub, id: LINK_ID },
        { frame: link, id: 'r' + 'c'.repeat(32), key: KEY },
      ],
    })
    let links: unknown = undefined
    await pump(
      clock,
      async () => {
        links = await owner.servers.frames.frameLinks(room)
        return Array.isArray(links) && links.length === 2
      },
      'the owner reads the links from the bridge'
    )
    expect(links).toEqual([
      { frame: pub, id: LINK_ID },
      { frame: link, id: 'r' + 'c'.repeat(32), key: KEY },
    ])

    const bob = await member('Bob')
    await joinWithCode(clock, owner, room, bob)
    expect(await refusal(bob.servers.frames.frameLinks(room))).toBe(
      'Needs the Manage server permission'
    )

    await owner.servers.frames.saveFrame(room, pub, {
      ch,
      mode: 'public_read',
      on: false,
      composer: false,
      origins: [],
    })
    await pump(
      clock,
      async () => (await asked('frame', pub)) === null,
      'a frame turned off shows nothing'
    )
  }, 180_000)
})
