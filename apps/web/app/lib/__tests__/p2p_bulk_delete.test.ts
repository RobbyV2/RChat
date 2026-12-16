import { expect, test } from 'bun:test'
import { logLines } from '../audit_format'
import { P } from '../p2p/acl/rules'
import { insertEvent, oldestBodies, purgeServer } from '../p2p/dag'
import { dmRoomId, loadMessages } from '../p2p/dm'
import { buildEvent, type Wire } from '../p2p/event_v1'
import { CHANNEL_CONTENT, SEAL } from '../p2p/event_v2'
import { keyId } from '../p2p/keys'
import { LOCAL } from '../p2p/limits'
import {
  PURGE_PER_DAY,
  PURGE_PER_MIN,
  purgeBody,
  purgeChunks,
  purgeNames,
  purgePaced,
  readPurge,
} from '../p2p/purge'
import { purgeShareKey, shareLive, shareTotal } from '../p2p/shares'
import { notAName } from '../names'
import { sound } from './helpers/proven'
import {
  bodies,
  deliver,
  general,
  Hub,
  joinWithCode,
  makeMember,
  ManualClock,
  planOf,
  pump,
  restart,
  signed,
  type Member,
} from './p2p_server_net'

const failed = (p: Promise<unknown>) =>
  p.then(
    () => null,
    (e: Error) => e.message
  )

const id = (n: number) => keyId(new Uint8Array(32).fill(n))

test('a purge names the messages it lists, or the ones its range, author and thread cover', () => {
  const at = (n: number, ts: number, author = id(1), thread: string | null = null) => ({
    id: id(n),
    ts,
    author,
    thread,
  })
  const listed = readPurge({ ch: 'c', ids: [id(10), id(11)] })!
  expect(purgeNames(listed, 500, at(10, 9000))).toBe(true)
  expect(purgeNames(listed, 500, at(12, 100))).toBe(false)
  const range = readPurge({
    ch: 'c',
    range: { to: 300, from: 100, by: id(1) },
    except: [id(21)],
    later: 'field',
  })!
  expect(purgeNames(range, 1000, at(20, 200))).toBe(true)
  expect(purgeNames(range, 1000, at(21, 200))).toBe(false)
  expect(purgeNames(range, 1000, at(22, 100))).toBe(false)
  expect(purgeNames(range, 1000, at(22, 300))).toBe(true)
  expect(purgeNames(range, 1000, at(22, 301))).toBe(false)
  expect(purgeNames(range, 1000, at(22, 200, id(2)))).toBe(false)
  expect(purgeNames(range, 1000, at(22, 200, id(1), id(30)))).toBe(false)
  // A range never reaches past the time its purge was signed.
  expect(purgeNames(range, 250, at(22, 260))).toBe(false)
  const thread = readPurge({ ch: 'c', thread: id(30), range: { to: 300 } })!
  expect(purgeNames(thread, 1000, at(22, 200, id(2), id(30)))).toBe(true)
  expect(purgeNames(thread, 1000, at(22, 200, id(2)))).toBe(false)
  for (const bad of [
    null,
    {},
    { ids: [] },
    { ids: ['x'] },
    { ids: [id(1)], range: { to: 1 } },
    { ids: [id(1)], except: [id(2)] },
    { range: { to: -1 } },
    { range: { to: 1, by: 'someone' } },
    { range: { to: 1 }, except: 'all' },
    { range: { to: 1 }, thread: 7 },
    { ids: Array.from({ length: 201 }, (_, i) => id(i % 250)) },
  ])
    expect(readPurge(bad)).toBeNull()
  expect(() => purgeBody({})).toThrow()
  const many = Array.from({ length: 450 }, (_, i) => String(i))
  expect(purgeChunks(many).map(r => r.ids!.length)).toEqual([200, 200, 50])
})

test('one sender signs a bounded number of purges a minute', () => {
  const owner = {}
  for (let i = 0; i < PURGE_PER_MIN; i++) expect(purgePaced(owner, 1000 + i)).toBe(true)
  expect(purgePaced(owner, 2000)).toBe(false)
  expect(purgePaced(owner, 62_000)).toBe(true)
  expect(purgePaced({}, 2000)).toBe(true)
})

const room3 = async () => {
  const clock = new ManualClock()
  const hub = new Hub()
  const a = await makeMember(hub, 'Alice', clock)
  const b = await makeMember(hub, 'Bob', clock)
  const c = await makeMember(hub, 'Cora', clock)
  const room = await a.servers.create('Tidy')
  await joinWithCode(clock, a, room, b)
  await joinWithCode(clock, a, room, c)
  const ch = general(a, room)
  const mod = await a.servers.roles.createRole(room, {
    name: 'Mod',
    color: null,
    bits: P.ManageMessages,
  })
  await a.servers.roles.assignRole(room, b.node.ik, mod)
  await pump(
    clock,
    () =>
      !!b.servers.views
        .view(room)
        ?.members.find(m => m.ik === b.node.ik)
        ?.roles?.includes(mod),
    'Bob is a moderator'
  )
  const say = async (m: Member, body: string) => {
    await clock.advance(10)
    return m.servers.messages.send(room, { ch, body })
  }
  const all = [a, b, c]
  const shows = (m: Member) => bodies(m, room, ch)
  const settled = (want: string[]) =>
    pump(
      clock,
      async () => {
        for (const m of all)
          if (JSON.stringify(await shows(m)) !== JSON.stringify(want)) return false
        return true
      },
      `everyone shows ${want.join(', ')}`
    )
  return { hub, clock, a, b, c, room, ch, mod, say, shows, settled }
}

test('a moderator deletes listed messages and a range by author, except the ones left out', async () => {
  const { clock, a, b, c, room, ch, say, settled } = await room3()
  expect(CHANNEL_CONTENT).not.toContain('purge')
  const c1 = await say(c, 'c1')
  await say(c, 'c2')
  const c3 = await say(c, 'c3')
  await say(a, 'a1')
  await say(b, 'b1')
  await settled(['c1', 'c2', 'c3', 'a1', 'b1'])
  await b.servers.purges.purge(room, ch, { ids: [c1] })
  await settled(['c2', 'c3', 'a1', 'b1'])
  expect(
    await b.servers.purges.purgeCount(room, ch, {
      range: { to: clock.now(), by: c.node.ik },
      except: [c3],
    })
  ).toEqual({ held: 1, more: true })
  await clock.advance(10)
  const range = await b.servers.purges.purge(room, ch, {
    range: { to: clock.now(), by: c.node.ik },
    except: [c3],
  })
  await settled(['c3', 'a1', 'b1'])
  // A message signed after the purge stays, whatever the range says.
  await say(c, 'c4')
  await settled(['c3', 'a1', 'b1', 'c4'])
  // The owner outranks the moderator: a range over everyone leaves the owner's message.
  await clock.advance(10)
  await b.servers.purges.purge(room, ch, { range: { to: clock.now() } })
  await settled(['a1'])
  // Bob's own message went at once on his device, body and all.
  const mine = (await b.store.db.getAll('events')).filter(
    r => r.room === room && r.type === 'msg' && r.sender === b.node.ik
  )
  expect(mine.every(r => r.purged === true)).toBe(true)
  const log = await a.servers.modlog.moderationLog(room, null)
  const purges = log.events.filter(e => e.t === 'purge')
  expect(purges.map(e => e.c.count)).toEqual([3, 1, 1])
  expect(purges.find(e => e.id === range)?.c).toMatchObject({
    ch,
    count: 1,
    more: true,
    authors: [c.node.ik],
  })
  const lines = logLines(purges, {
    member: ik => notAName(ik === c.node.ik ? 'Cora' : 'Someone'),
    role: () => null,
    channel: () => '#general',
    text: t => t,
    items: [],
  })
  expect(lines.find(l => l.id === range)).toMatchObject({
    act: 'Delete messages',
    target: '#general',
    facts: [
      ['Messages', 'At least 1'],
      ['From', 'Cora'],
    ],
  })
  for (const m of [a, b, c])
    for (const l of m.servers.sync.linksOf(room)) expect(l.session.strikes).toBe(0)
}, 120_000)

test('a purge keeps what it names when its signer’s oldest bodies go for space', async () => {
  const { hub, clock, a, b, c, room, ch, say, settled } = await room3()
  await say(c, 'c1')
  const b1 = await say(b, 'b1')
  await settled(['c1', 'b1'])
  await clock.advance(10)
  const purge = await b.servers.purges.purge(room, ch, {
    range: { to: clock.now(), by: c.node.ik },
  })
  await settled(['b1'])
  const oldest = await oldestBodies(a.store.db, room, b.node.ik, 1e9, clock.now(), LOCAL.dag)
  expect(oldest.ids).toContain(b1)
  expect(oldest.ids).not.toContain(purge)
  await purgeServer(a.store.db, room, oldest.ids, a.node.ik, 'evict')
  const again = await restart(hub, a, clock)
  expect(await bodies(again, room, ch)).not.toContain('c1')
})

test('a room stores a bounded number of one sender’s purges a day; more wait for the next day', async () => {
  const { clock, a, b, c, room, ch, say, settled } = await room3()
  await say(c, 'c1')
  await settled(['c1'])
  const key = purgeShareKey(room, b.node.ik)
  await b.servers.purges.purge(room, ch, { range: { to: clock.now() } })
  await settled([])
  const counted = shareTotal(shareLive(await a.store.db.get('meta', key), clock.now()))
  expect(counted.n).toBe(1)
  // The day's allowance is used up on Alice's device.
  const hour = Math.floor(clock.now() / LOCAL.share.hourMs)
  await a.store.db.put('meta', [[hour, PURGE_PER_DAY, 0]], key)
  await b.node.setPaused(true)
  const more = await signed(b, room, 'purge', { ch, range: { to: clock.now() } })
  expect(await deliver(a, room, more.wire, clock.now())).toBe('quota')
  // The same purges a day ago count nothing.
  await a.store.db.put('meta', [[hour - LOCAL.share.hours, PURGE_PER_DAY, 0]], key)
  expect(await deliver(a, room, more.wire, clock.now())).toBe('new')
})

test('a purge reaches a message its signer never held, and not one positioned after a later change', async () => {
  const { clock, a, b, c, room, ch, say, settled, shows } = await room3()
  await say(c, 'seen')
  await settled(['seen'])
  // Cora signs a message that reaches nobody yet.
  const before = await planOf(c, room, 'msg', 'c')
  const late = await signed(c, room, 'msg', { body: 'unseen', ch })
  await clock.advance(1000)
  // Bob signs a purge at his position now, dated a little ahead; it is delivered after the room
  // changes.
  const purge = await signed(
    b,
    room,
    'purge',
    { ch, range: { to: clock.now() + 60_000 } },
    { ts: clock.now() + 3000 }
  )
  await a.servers.roles.createRole(room, { name: 'Later', color: null, bits: 0 })
  await pump(
    clock,
    () => Object.keys(c.servers.views.view(room)?.roles ?? {}).length === 2,
    'Cora has the role',
    100
  )
  const after = await signed(
    c,
    room,
    'msg',
    { body: 'after', ch },
    { cprev: late.id, seq: before.seq + 2, ts: clock.now() }
  )
  expect(clock.now()).toBeLessThan((purge.wire.ev as unknown as { ts: number }).ts)
  expect(await deliver(a, room, purge.wire, clock.now())).toBe('new')
  expect(await shows(a)).toEqual(['seen'])
  const seal = await signed(b, room, SEAL, {}, { cprev: purge.id, seq: purge.seq + 1 })
  expect(await deliver(a, room, seal.wire, clock.now())).toBe('new')
  expect(await shows(a)).toEqual([])
  expect(await deliver(a, room, late.wire, clock.now())).toBe('new')
  expect(await shows(a)).toEqual([])
  expect(await deliver(a, room, after.wire, clock.now())).toBe('new')
  expect(await shows(a)).toEqual(['after'])
  void say
}, 120_000)

test('a purge signed after its signer lost the permission deletes nothing; an earlier one stands', async () => {
  const { clock, a, b, c, room, ch, mod, say, settled } = await room3()
  const c1 = await say(c, 'c1')
  await say(c, 'c2')
  await settled(['c1', 'c2'])
  await b.servers.purges.purge(room, ch, { ids: [c1] })
  await settled(['c2'])
  await a.servers.roles.revokeRole(room, b.node.ik, mod)
  await pump(
    clock,
    () =>
      !b.servers.views
        .view(room)
        ?.members.find(m => m.ik === b.node.ik)
        ?.roles?.includes(mod),
    'Bob is demoted'
  )
  expect(await failed(b.servers.purges.purge(room, ch, { ids: [c1] }))).toContain('no messages')
  await clock.advance(10)
  await b.servers.purges.purge(room, ch, { range: { to: clock.now() } })
  await say(a, 'a1')
  await settled(['c2', 'a1'])
}, 120_000)

test('a timed-out moderator deletes only their own messages, one by one and in bulk', async () => {
  const { clock, a, b, c, room, ch, say, settled, shows } = await room3()
  const c1 = await say(c, 'c1')
  const b1 = await say(b, 'b1')
  const c2 = await say(c, 'c2')
  await say(b, 'b2')
  await settled(['c1', 'b1', 'c2', 'b2'])
  await a.servers.roles.timeout(room, b.node.ik, 3600)
  await pump(
    clock,
    () => [a, b, c].every(m => m.servers.views.view(room)?.members.some(x => x.timeoutUntil)),
    'Bob is timed out'
  )
  expect(await failed(b.servers.purges.purge(room, ch, { ids: [c1] }))).toContain('no messages')
  expect(await failed(b.servers.messages.redact(room, c1))).toBe("You can't delete this message")
  // An app that signs them anyway: admitted like any deletion, and they delete nothing.
  const purge = await signed(b, room, 'purge', { ch, ids: [c1] })
  const redact = await signed(
    b,
    room,
    'redact',
    { ch, target: c2 },
    { cprev: purge.id, seq: purge.seq + 1 }
  )
  const seal = await signed(b, room, SEAL, {}, { cprev: redact.id, seq: redact.seq + 1 })
  for (const m of [a, c]) {
    for (const e of [purge, redact, seal])
      expect(await deliver(m, room, e.wire, clock.now())).toBe('new')
    expect(await shows(m)).toEqual(['c1', 'b1', 'c2', 'b2'])
  }
  void b1
}, 120_000)

test('a timed-out moderator deletes their own messages', async () => {
  const { clock, a, b, c, room, ch, say, settled } = await room3()
  await say(c, 'c1')
  const b1 = await say(b, 'b1')
  const b2 = await say(b, 'b2')
  await settled(['c1', 'b1', 'b2'])
  await a.servers.roles.timeout(room, b.node.ik, 3600)
  await pump(
    clock,
    () => [a, b, c].every(m => m.servers.views.view(room)?.members.some(x => x.timeoutUntil)),
    'Bob is timed out'
  )
  await b.servers.purges.purge(room, ch, { ids: [b1] })
  await settled(['c1', 'b2'])
  await b.servers.messages.redact(room, b2)
  await settled(['c1'])
}, 120_000)

const pair = async () => {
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
  const read = async (m: Member) =>
    (await loadMessages(m.store.db, room, m.node.ik, m === a ? b.node.ik : a.node.ik)).messages.map(
      x => x.body
    )
  const settled = (want: string[]) =>
    pump(
      clock,
      async () =>
        JSON.stringify(await read(a)) === JSON.stringify(want) &&
        JSON.stringify(await read(b)) === JSON.stringify(want),
      `both show ${want.join(', ')}`
    )
  return { clock, a, b, room, read, settled }
}

test('in a direct conversation a purge deletes only its sender’s messages, on both devices', async () => {
  const { clock, a, b, room, settled } = await pair()
  const mine = await a.dms.room(room)
  const his = await b.dms.room(room)
  const say = async (m: Member, body: string) => {
    await clock.advance(10)
    return m.dms.send(m === a ? mine : his, { body })
  }
  await say(a, 'a1')
  const b1 = await say(b, 'b1')
  const a2 = await say(a, 'a2')
  await say(a, 'a3')
  await settled(['a1', 'b1', 'a2', 'a3'])
  expect(await failed(a.dms.purge(mine, { ids: [b1] }))).toContain("can't delete")
  expect(await a.dms.purgeCount(mine, { range: { to: clock.now() }, except: [a2] })).toEqual({
    held: 2,
    more: true,
  })
  await clock.advance(10)
  await a.dms.purge(mine, { range: { to: clock.now() }, except: [a2] })
  await settled(['b1', 'a2'])
  // A purge that lists the other person's message changes nothing.
  const author = a.node.author()!
  const rec = (await a.store.room(room))!
  const forged = buildEvent(
    author,
    room,
    'purge',
    { ids: [b1] } as never,
    rec.heads.map(h => h.id),
    Math.max(...rec.heads.map(h => h.depth)) + 1,
    clock.now()
  )
  await insertEvent(b.store.db, forged.id, sound(forged.wire), clock.now(), {
    me: b.node.ik,
    peer: a.node.ik,
    lim: LOCAL.dag,
  })
  expect((await b.store.event(b1))?.redacted).toBe(false)
}, 120_000)

test('a purge in a direct conversation frees the files of what it deletes, and covers late arrivals', async () => {
  const clock = new ManualClock()
  const hub = new Hub()
  const a = await makeMember(hub, 'Alice', clock)
  const other = id(9)
  const room = dmRoomId(a.node.ik, other)
  const author = a.node.author()!
  const ctx = { me: a.node.ik, peer: other, lim: LOCAL.dag }
  const att = { h: id(7), size: 5, blocks: 1, name: 'f.txt', mime: 'text/plain' }
  const msg = buildEvent(author, room, 'msg', { body: 'file', att: [att] }, [], 0, 1000)
  const first = await insertEvent(a.store.db, msg.id, sound(msg.wire), 1000, ctx)
  expect(first.status === 'new' && first.rec.atts).toEqual([att.h])
  const purge = buildEvent(
    author,
    room,
    'purge',
    { range: { to: 5000 } } as never,
    [msg.id],
    1,
    5000
  )
  const res = await insertEvent(a.store.db, purge.id, sound(purge.wire), 5000, ctx)
  expect(res.status === 'new' && res.freed).toEqual([att.h])
  expect((await a.store.event(msg.id))?.redacted).toBe(true)
  // A message of the range that arrives after the purge is stored without its text.
  const late = buildEvent(author, room, 'msg', { body: 'late' }, [], 0, 2000)
  const born = await insertEvent(a.store.db, late.id, sound(late.wire), 6000, ctx)
  expect(born.status === 'new' && born.rec.redacted).toBe(true)
  const newer = buildEvent(author, room, 'msg', { body: 'newer' }, [purge.id], 2, 7000)
  const kept = await insertEvent(a.store.db, newer.id, sound(newer.wire), 7000, ctx)
  expect(kept.status === 'new' && kept.rec.redacted).toBe(false)
}, 60_000)

test('purges past the pace a link takes wait for the next sync, at no cost to the sender', async () => {
  const { clock, a, b, room, ch, say, settled } = await room3()
  const ids: string[] = []
  for (let i = 0; i < PURGE_PER_MIN + 5; i++) ids.push(await say(b, `m${i}`))
  await say(a, 'kept')
  await pump(clock, async () => (await bodies(a, room, ch)).length === ids.length + 1, 'all sent')
  const purges: Wire[] = []
  let prev: { id: string; seq: number } | undefined
  for (const target of ids) {
    const purge = await signed(
      b,
      room,
      'purge',
      { ch, ids: [target] },
      prev ? { cprev: prev.id, seq: prev.seq + 1 } : {}
    )
    const seal = await signed(b, room, SEAL, {}, { cprev: purge.id, seq: purge.seq + 1 })
    purges.push(purge.wire, seal.wire)
    prev = seal
  }
  const link = a.servers.sync.linksOf(room).find(l => l.ik === b.node.ik)
  const ingest = (
    a.servers.sync as unknown as { ingest(l: typeof link, raw: unknown[]): Promise<number> }
  ).ingest.bind(a.servers.sync)
  if (!link) throw new Error('no link')
  await ingest(link, purges)
  expect(link.session.strikes).toBe(0)
  expect((await bodies(a, room, ch)).length).toBe(ids.length + 1 - PURGE_PER_MIN)
  void settled
}, 120_000)
