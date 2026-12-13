import { expect, test } from 'bun:test'
import type { PollReq } from '../api/gen'
import { loadMessages, deriveMessage, dmRoomId } from '../p2p/dm'
import type { EventRecord } from '../p2p/db'
import type { ServerCtx } from '../p2p/server/context'
import { getFor as serveGetFor } from '../p2p/server/serve'
import type { MsgContent } from '../p2p/content'
import {
  forwardedPoll,
  peerPoll,
  pollAtTime,
  pollSnapshot,
  pollVoters,
  preparePoll,
  sentChoices,
} from '../p2p/polls'
import {
  Hub,
  ManualClock,
  makeMember,
  limits,
  stopMember,
  restart,
  general,
  joinWithCode,
  pump,
  type Member,
} from './p2p_server_net'
import { P } from '../p2p/state'
import { buildEvent, validate } from '../p2p/event_v1'
import { insertEvent, storedSize, unfinishedDmPolls } from '../p2p/dag'
import { asMessage } from '../p2p/shown_message'

const failed = (p: Promise<unknown>) =>
  p.then(
    () => null,
    (e: Error) => e.message
  )
const req: PollReq = {
  question: 'Dinner?',
  kind: 'ranked',
  options: [{ text: 'Soup' }, { text: 'Pasta' }],
  allow_add: true,
  show_results: 'after_vote',
}
const user = (ik: string) => ({
  username: ik,
  display_name: ik,
  avatar_kind: 'color' as const,
  avatar_color: null,
  avatar_image: null,
})
const record = (id: string, type: string, sender: string, ts: number, c: object) =>
  ({
    id,
    type,
    sender,
    room: 'room',
    effTs: ts,
    sortKey: id,
    seq: 1,
    redacted: false,
    wire: { ev: { ts, type, sender, room: 'room' }, c },
  }) as EventRecord
const make = (req: PollReq) =>
  record('source', 'msg', 'ann', 0, { body: req.question, poll: preparePoll(req, 0).def })
const fx = (type: string, who: string, ts: number, c: object, id = String(ts)) =>
  record(id, type, who, ts, { target: 'source', ...c })
const pick = (who: string, ts: number, ...keys: string[]) =>
  fx('ballot', who, ts, { choices: keys.map((option, i) => ({ option, value: i + 1 })) })

test('a reader folds signed options, actual votes, deadlines and republished public snapshots in any arrival order', () => {
  const post = make({ ...req, duration_seconds: 60 })
  const first = pick('sam', 1000, '2', '1')
  const add = fx('poll_opt', 'sam', 2000, { text: '  Beans ', emoji: '❤' }, 'beans')
  const second = pick('sam', 3000, 'beans')
  const wrong = pick('sam', 4000, 'missing')
  const late = pick('liz', 61_000, '1')
  const adds = Array.from({ length: 23 }, (_, i) =>
    fx('poll_opt', 'sam', 5000 + i, { text: 'Side ' + i }, 'side-' + i)
  )
  const input = [
    first,
    add,
    second,
    wrong,
    late,
    ...adds,
    fx('poll_opt', 'sam', 5001, { text: 'BEANS' }, 'duplicate'),
  ]
  const a = peerPoll(post, input, 'sam', 40_000)!
  expect(peerPoll(post, [...input].reverse(), 'sam', 40_000)).toEqual(a)
  expect(a.poll.options).toHaveLength(20)
  expect(a.poll.options[2]).toEqual({ text: 'Beans', emoji: '❤️', id: 3 })
  expect(a.keys).not.toContain('duplicate')
  expect(a.poll.mine).toEqual([3])
  expect(a.poll.results?.winner).toBe(3)
  expect(a.poll.voters).toBe(1)
  expect(sentChoices(a, [3, 2])).toEqual([
    { option: 'beans', value: 1 },
    { option: '2', value: 2 },
  ])
  expect(pollSnapshot(a.poll)).toMatchObject({ snapshot: true, mine: null, results: null })
  const unseen = peerPoll(post, input, 'liz', 40_000)!
  expect(unseen.poll.results).toBeNull()
  expect(pollAtTime(unseen, 60).results).toEqual(a.poll.results)
  const frozen = forwardedPoll({
    ...pollSnapshot(pollAtTime(unseen, 60)),
    votes: ['a private name'],
    mine: [1],
  })!
  expect(frozen).toMatchObject({ snapshot: true, closed: true, mine: null, voters: 1 })
  expect(JSON.stringify(frozen)).not.toContain('a private name')
  const reopened = fx('poll_state', 'ann', 65_000, { open: true })
  const relayed = peerPoll(
    post,
    [...input, reopened, pick('sam', 66_000), pick('liz', 67_000, '1')],
    'liz',
    68_000
  )!
  expect(relayed.poll).toMatchObject({ closed: false, closes_at: null, voters: 1, mine: [1] })
})

test('a locked ballot keeps its first valid choice and a malformed poll stays readable text', () => {
  const post = make({ ...req, allow_change: false })
  const forged = fx('poll_state', 'sam', 1050, { open: false })
  const cases = [
    pick('rita', 300, '999'),
    pick('rita', 500, '2'),
    pick('rita', 600),
    pick('rita', 700, '1'),
    forged,
    pick('bob', 1200, '1'),
  ]
  const v = peerPoll(post, cases, 'rita', 5000)!
  expect(v.poll).toMatchObject({ closed: false, voters: 2, mine: [2] })
  const bad = record('bad', 'msg', 'ann', 0, { body: 'Dinner?', poll: { kind: 'new_kind' } })
  const row = deriveMessage(bad, [], null, [], 'ann', new Map(), 'sam', 0)!
  expect(row.poll).toBeUndefined()
  expect(asMessage(row, 1, 0, user, 'sam')).toMatchObject({
    kind: 'user',
    content: 'Dinner?',
    poll: null,
  })
  expect((post.wire.c as MsgContent).body).toBe('Dinner?')
  expect(() => preparePoll({ ...req, anonymous: true }, 0)).toThrow('Anonymous')
})

test('voters paginate by signed time and voter, with rank filters using only first choices', () => {
  const post = make({ ...req, show_results: 'always' })
  const events = Array.from({ length: 74 }, (_, i) =>
    fx(
      'ballot',
      'voter' + String(i).padStart(2, '0'),
      22,
      {
        choices: [
          { option: '1', value: 1 },
          { option: '2', value: 2 },
        ],
      },
      'id' + i
    )
  )
  const view = peerPoll(post, events, 'ann', 500)!
  const first = pollVoters(view, 1, null, user)
  const second = pollVoters(view, 1, first.next, user)
  expect(first.items).toHaveLength(50)
  expect(second.items).toHaveLength(24)
  expect(second.next).toBeNull()
  expect(new Set([...first.items, ...second.items].map(v => v.user.username)).size).toBe(74)
  expect(pollVoters(view, 2, null, user).items).toEqual([])
})

test('two signed room identities see the same yes/no counts and read only their subscribed channel', async () => {
  const clock = new ManualClock()
  const hub = new Hub()
  const a = await makeMember(hub, 'Alice', clock)
  const b = await makeMember(hub, 'Bob', clock)
  const c = await makeMember(hub, 'Cora', clock)
  const room = await a.servers.create('Polls')
  await joinWithCode(clock, a, room, b)
  await joinWithCode(clock, a, room, c)
  const ch = general(a, room)
  await a.servers.setOverwrite(room, ch, 'u:' + c.node.ik, 0, P.ViewChannel)
  await pump(
    clock,
    () => !c.servers.views.view(room)?.channels.some(x => x.id === ch),
    'Cora no longer sees the channel'
  )
  const id = await a.servers.messages.send(room, {
    ch,
    body: 'Coming?',
    poll: { question: 'Coming?', kind: 'yes_no', show_results: 'after_close' },
  })
  const read = async (m: Member) =>
    (await m.servers.loadChannel(room, ch)).messages.find(x => x.id === id)?.poll?.poll
  await pump(clock, async () => !!(await read(b)), 'Bob receives the poll')
  expect(await read(b)).toMatchObject({ kind: 'yes_no', voters: 0, results: null, mine: null })
  const ballot = await b.servers.messages.pollAction(room, id, {
    type: 'ballot',
    choices: [{ option: '1', value: 1 }],
  })
  await pump(clock, async () => (await read(a))?.voters === 1, 'Alice receives the ballot')
  expect((await read(a))?.mine).toBeNull()
  expect(
    await failed(b.servers.messages.pollAction(room, id, { type: 'poll_state', open: false }))
  ).toContain('author')
  await a.servers.messages.pollAction(room, id, { type: 'poll_state', open: false })
  await pump(clock, async () => (await read(b))?.closed === true, 'Bob receives the closure')
  expect((await read(b))?.results).toEqual((await read(a))?.results)
  expect((await read(b))?.mine).toEqual([1])
  expect(await c.store.event(id)).toBeUndefined()
  expect(await c.store.event(ballot)).toBeUndefined()
  const denied = a.servers.sync.linksOf(room).find(l => l.ik === c.node.ik)!
  const get = (l: typeof denied, ids: string[]) =>
    serveGetFor(a.servers as unknown as ServerCtx, l, ids)
  expect(await get(denied, [id, ballot])).toEqual([])
  await a.servers.messages.pollAction(room, id, { type: 'poll_state', open: true })
  await pump(clock, async () => (await read(b))?.closed === false, 'Bob receives the reopen')
  await b.servers.messages.pollAction(room, id, { type: 'ballot', choices: [] })
  await pump(clock, async () => (await read(a))?.voters === 0, 'Alice receives the retraction')
}, 60_000)

test('direct contacts create, vote, filter, close and re-open a signed rating poll', async () => {
  const clock = new ManualClock()
  const hub = new Hub()
  const a = await makeMember(hub, 'Alice', clock)
  const b = await makeMember(hub, 'Bob', clock)
  await a.node.addContact(await b.node.myCard())
  await pump(clock, () => b.node.contact(a.node.ik)?.state === 'incoming', 'contact request')
  await b.node.accept(a.node.ik)
  const room = dmRoomId(a.node.ik, b.node.ik)
  await pump(clock, () => a.dms.online(room) && b.dms.online(room), 'both direct links')
  await Promise.all([a.dms.open(b.node.ik), b.dms.open(a.node.ik)])
  const mine = await a.dms.room(room),
    his = await b.dms.room(room)
  const id = await a.dms.send(mine, {
    body: 'Score?',
    poll: { question: 'Score?', kind: 'rating', scale: 10 },
  })
  const read = async (m: Member) =>
    (
      await loadMessages(m.store.db, room, m.node.ik, m === a ? b.node.ik : a.node.ik)
    ).messages.find(x => x.id === id)?.poll
  await pump(clock, async () => !!(await read(b)), 'direct poll')
  await b.dms.pollAction(his, id, { type: 'ballot', choices: [{ option: '0', value: 8 }] })
  await pump(clock, async () => (await read(a))?.poll.voters === 1, 'direct vote')
  expect((await read(a))?.poll.results?.average).toBe(8)
  expect(pollVoters((await read(a))!, 8, null, user).items[0].user.username).toBe(b.node.ik)
  expect(await failed(b.dms.pollAction(his, id, { type: 'poll_state', open: false }))).toContain(
    'author'
  )
  await a.dms.pollAction(mine, id, { type: 'poll_state', open: false })
  await pump(clock, async () => (await read(b))?.poll.closed === true, 'closed direct poll')
  expect(await failed(b.dms.pollAction(his, id, { type: 'ballot', choices: [] }))).toContain(
    'closed'
  )
  await a.dms.pollAction(mine, id, { type: 'poll_state', open: true })
  await pump(clock, async () => (await read(b))?.poll.closed === false, 'reopened direct poll')
  await b.dms.pollAction(his, id, { type: 'ballot', choices: [] })
  await pump(clock, async () => (await read(a))?.poll.voters === 0, 'removed direct vote')
}, 60_000)

test('a delayed signed DM close restores the earlier ballot body from its voter', async () => {
  const clock = new ManualClock()
  const hub = new Hub()
  let a = await makeMember(hub, 'Alice', clock)
  const b = await makeMember(hub, 'Bob', clock)
  await a.node.addContact(await b.node.myCard())
  await pump(clock, () => b.node.contact(a.node.ik)?.state === 'incoming', 'contact request')
  await b.node.accept(a.node.ik)
  const room = dmRoomId(a.node.ik, b.node.ik)
  await pump(clock, () => a.dms.online(room) && b.dms.online(room), 'direct links')
  await Promise.all([a.dms.open(b.node.ik), b.dms.open(a.node.ik)])
  const id = await a.dms.send(await a.dms.room(room), {
    body: 'Score?',
    poll: { question: 'Score?', kind: 'rating', scale: 5 },
  })
  await pump(clock, async () => !!(await b.store.event(id)), 'received poll')
  const his = await b.dms.room(room)
  const first = await b.dms.pollAction(his, id, {
    type: 'ballot',
    choices: [{ option: '0', value: 2 }],
  })
  await pump(clock, async () => !!(await a.store.event(first)), 'received first ballot')
  const original = (await a.store.event(first))!
  const close = buildEvent(
    a.node.author()!,
    room,
    'poll_state',
    { target: id, open: false },
    [first],
    original.depth + 1,
    original.wire.ev.ts + 1
  )
  await clock.advance(500)
  const second = await b.dms.pollAction(his, id, {
    type: 'ballot',
    choices: [{ option: '0', value: 4 }],
  })
  await pump(
    clock,
    async () => !!(await a.store.event(first))?.purged,
    'compacted superseded ballot'
  )
  expect((await a.store.event(first))?.wire.c).toBeNull()
  expect((await b.store.event(first))?.wire.c).toEqual(original.wire.c)
  const average = async () =>
    (await loadMessages(a.store.db, room, a.node.ik, b.node.ik)).messages.find(m => m.id === id)
      ?.poll?.poll.results?.average
  expect(await average()).toBe(4)
  // A device quits just after the signed close is committed, before the arrival callback.
  // Starting again must find the lost work and request the missing vote from the real link.
  const checked = validate(close.wire, {
    room,
    members: [a.node.ik, b.node.ik],
    devices: ik => a.node.devicesOf(ik),
  })
  if (!checked.ok) throw new Error(checked.why)
  expect(
    (
      await insertEvent(a.store.db, checked.id, checked.wire, clock.now(), {
        me: a.node.ik,
        peer: b.node.ik,
        lim: a.dms.dag,
      })
    ).status
  ).toBe('new')
  expect((await unfinishedDmPolls(a.store.db)).get(room)).toContain(id)
  stopMember(a)
  a = await restart(hub, a, clock)
  await pump(clock, async () => (await average()) === 2, 'earlier vote fetched and counted')
  expect((await a.store.event(first))?.wire.c).toEqual(original.wire.c)
  expect((await a.store.room(room))?.pollWanted ?? []).toEqual([])
  expect((await unfinishedDmPolls(a.store.db)).get(room) ?? []).toEqual([])
  expect((await a.store.event(second))?.sender).toBe(b.node.ik)
  // Another ordinary message fits by dropping a remote ballot before touching any message.
  // The just-restored first ballot has its normal refetch grace period.
  const current = (await a.store.room(room))!
  const incoming = buildEvent(
    b.node.author()!,
    room,
    'msg',
    { body: 'Still here' },
    [second],
    (await b.store.event(second))!.depth + 1,
    clock.now()
  )
  limits(a).dag.roomBytes = current.bytes! + storedSize(incoming.wire) - 1
  b.dms.sync.push(room, incoming.id, incoming.wire)
  await pump(
    clock,
    async () => !!(await a.store.event(incoming.id)),
    'message fits ahead of an older ballot'
  )
  expect((await a.store.event(second))?.purged).toBe(true)
  expect((await a.store.event(id))?.wire.c).not.toBeNull()
  expect((await a.store.room(room))!.bytes!).toBeLessThanOrEqual(limits(a).dag.roomBytes)
}, 60_000)
