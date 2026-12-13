import { describe, expect, test } from 'bun:test'
import { Hub, ManualClock, waitFor } from './p2p_net'
import { eventually, general, joinWithCode, makeMember, pump } from './p2p_server_net'
import type { Member } from './p2p_server_net'
import type { EventRecord } from '../p2p/db'
import { peerSender } from '../p2p/inbox_source'
import { countWithPings } from '../p2p/ping_records'
import { LOCAL } from '../p2p/limits'
import { dmRoomId } from '../p2p/dm'
import { PING_LOG, type PingRec } from '../p2p/inbox'
import { PingLog, pingAlive, pingOf, pingText } from '../p2p/ping_log'

const friends = async (a: Member, b: Member) => {
  await a.node.addContact(await b.node.myCard())
  await waitFor(() => b.node.contact(a.node.ik)?.state === 'incoming', 'request')
  await b.node.accept(a.node.ik)
  const room = dmRoomId(a.node.ik, b.node.ik)
  await waitFor(() => a.dms.online(room) && b.dms.online(room), 'sync links')
  await a.dms.open(b.node.ik)
  await b.dms.open(a.node.ik)
  return room
}

const logOf = (m: Member) => {
  const log = new PingLog({
    store: m.store,
    dms: m.dms,
    servers: m.servers,
  })
  return { log }
}

const stored = async (m: Member) => (await m.store.meta<{ list: PingRec[] }>(PING_LOG))?.list ?? []

describe('the P2P ping log against real conversations', () => {
  test('direct mentions persist with their counters before any arrival callback writes', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const room = await friends(a, b)
    const ref = peerSender('p2p:work', b.node.ik, a.node.ik)
    expect(ref).toMatch(/^[0-9a-f]{64}$/)
    expect(ref).not.toBe(a.node.ik)
    expect(peerSender('p2p:home', b.node.ik, a.node.ik)).not.toBe(ref)
    expect(peerSender('p2p:work', a.node.ik, a.node.ik)).not.toBe(ref)
    const arrived: EventRecord[] = []
    b.dms.onArrive(x => x.ping && arrived.push(x.rec))
    for (const body of ['hey @Bob', 'and @Bob again', 'one more @Bob'])
      await a.dms.send(await a.dms.room(room), { body })
    await eventually(async () => (await b.store.room(room))?.pings === 3, 'pinged')
    await eventually(() => arrived.length === 3, 'arrivals')

    const list = await stored(b)
    const { log } = logOf(b)
    expect(list.map(p => p.id).sort()).toEqual(arrived.map(r => r.id).sort())
    for (const p of list) {
      const rec = arrived.find(r => r.id === p.id)!
      expect([p.at, p.seq, p.actor, p.seen]).toEqual([rec.receivedAt, rec.seq, a.node.ik, false])
    }

    // Marking one: its row is seen and its counter goes down; the read position stays.
    const before = (await b.store.room(room))!
    expect(await log.mark([arrived[0].id])).toBe(1)
    const after = (await b.store.room(room))!
    expect([after.pings, after.unread, after.readSeq]).toEqual([2, before.unread, before.readSeq])
    expect((await log.read()).list.find(p => p.id === arrived[0].id)?.seen).toBe(true)
    // Marked already: nothing more comes off.
    expect(await log.mark([arrived[0].id])).toBe(0)
    expect((await b.store.room(room))!.pings).toBe(2)

    // A failed write cuts no counter.
    const realTx = b.store.db.transaction.bind(b.store.db)
    b.store.db.transaction = ((...args: Parameters<typeof realTx>) => {
      if (args[1] === 'readwrite') throw new Error('refused')
      return realTx(...args)
    }) as typeof realTx
    expect(await log.mark([arrived[1].id])).toBe(0)
    b.store.db.transaction = realTx
    expect((await b.store.room(room))!.pings).toBe(2)
    expect((await log.read()).list.find(p => p.id === arrived[1].id)?.seen).toBe(false)

    // Reading the conversation reads its rows: marking them then cuts nothing.
    await b.dms.markRead(room)
    const { readSeq } = await log.read()
    expect(readSeq.get(room)).toBe((await b.store.room(room))!.lastSeq)
    expect(await log.mark([arrived[1].id, arrived[2].id])).toBe(0)
  })

  test('a reading tab sees the pings noted so far, and the sender clock never sets the time', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const room = await friends(a, b)
    const arrived: EventRecord[] = []
    b.dms.onArrive(x => x.ping && arrived.push(x.rec))
    await a.dms.send(await a.dms.room(room), { body: 'hi @Bob' })
    await eventually(() => arrived.length === 1, 'arrival')
    const { log } = logOf(b)
    // Sent while we were offline: an hour old by the sender's clock, arriving now.
    const late = { ...arrived[0], effTs: arrived[0].receivedAt - 3_600_000 }
    expect(pingOf(room, null, 'mention', late).at).toBe(arrived[0].receivedAt)
    // A fresh reader has no arrival callbacks and no delayed writes.
    const { list } = await log.read()
    expect(list.map(p => [p.id, p.at])).toEqual([[late.id, late.receivedAt]])
    expect(await pingAlive(b.store, list[0])).toBe(true)
    expect((await pingText(b.store, list[0]))?.content).toBe('hi @Bob')
    // Deleted by its author: the list can no longer show it.
    await a.dms.redact(await a.dms.room(room), late.id)
    await eventually(async () => !(await pingAlive(b.store, list[0])), 'deleted here')
    expect(await pingText(b.store, list[0])).toBe(null)
  })

  test('concurrent readers can take each ping off its counter only once', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const room = await friends(a, b)
    const first = await a.dms.send(await a.dms.room(room), { body: 'hey @Bob' })
    await a.dms.send(await a.dms.room(room), { body: 'again @Bob' })
    await eventually(async () => (await b.store.room(room))?.pings === 2, 'both mentions arrived')
    const { log } = logOf(b)
    const counts = await Promise.all([log.mark([first]), log.mark([first])])
    expect(counts.sort()).toEqual([0, 1])
    expect((await b.store.room(room))?.pings).toBe(1)
  })

  test('an expired message stays hidden while its scheduled deletion is pending', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const room = await friends(a, b)
    await a.dms.send(await a.dms.room(room), { body: 'hello @Bob', exp: 300 })
    await eventually(async () => (await stored(b)).length === 1, 'timed mention arrived')
    const [row] = await stored(b)
    expect(await pingAlive(b.store, row, clock.now)).toBe(true)
    const later = () => clock.now() + 300_001
    expect(await pingAlive(b.store, row, later)).toBe(false)
    expect(await pingText(b.store, row, later)).toBeNull()
  })

  test('a failed inbox seal leaves the room counter unchanged', async () => {
    const clock = new ManualClock()
    const b = await makeMember(new Hub(), 'Bob', clock)
    const room = await b.servers.create('Pings')
    const before = await b.store.room(room)
    await b.store.sealing.setRoom(room, true)
    const box = b.store.sealing.box
    b.store.sealing.box = async () => {
      throw new Error('failed seal')
    }
    try {
      const ping: PingRec = {
        id: 'event',
        room,
        ch: general(b, room),
        kind: 'mention',
        actor: 'sender',
        at: clock.now(),
        seq: 1,
        emoji: null,
        target: null,
        seen: false,
      }
      await expect(
        countWithPings(
          b.store,
          room,
          r => ({ ...r, pings: r.pings + 1 }),
          [ping],
          clock.now(),
          LOCAL.inbox
        )
      ).rejects.toThrow('failed seal')
      expect(await b.store.room(room)).toEqual(before)
      expect(await stored(b)).toEqual([])
    } finally {
      b.store.sealing.box = box
    }
  })

  test('room previews require the current room decision and follow accepted edits and removals', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const room = await a.servers.create('Inbox')
    const ch = general(a, room)
    await joinWithCode(clock, a, room, b)
    const id = await a.servers.messages.send(room, { ch, body: 'hey @Bob' })
    await pump(clock, async () => (await stored(b)).some(p => p.id === id), 'mention')
    const [p] = await stored(b)
    const text = async () => pingText(b.store, p, clock.now, await b.servers.inboxDisplay([p]))
    expect(await pingText(b.store, p, clock.now)).toBeNull()
    expect(
      await pingText(b.store, { ...p }, clock.now, await b.servers.inboxDisplay([p]))
    ).toBeNull()
    expect((await text())?.content).toBe('hey @Bob')
    await a.servers.messages.edit(room, id, 'see you soon')
    await pump(clock, async () => (await text())?.content === 'see you soon', 'edit visible')
    await a.servers.messages.redact(room, id)
    await pump(clock, async () => (await text()) === null, 'mention no longer visible')
  })

  test('server channel pings come off the channel counter', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const room = await a.servers.create('Pings')
    const ch = general(a, room)
    await joinWithCode(clock, a, room, b)
    const { log } = logOf(b)
    await a.servers.messages.send(room, { ch, body: 'hey @Bob' })
    await a.servers.messages.send(room, { ch, body: 'again @Bob' })
    await pump(clock, () => b.servers.views.view(room)?.chans[ch]?.pings === 2, 'b pinged')
    const { list } = await log.read()
    expect(list.map(p => [p.room, p.ch, p.kind])).toEqual([
      [room, ch, 'mention'],
      [room, ch, 'mention'],
    ])
    const readSeq = b.servers.views.view(room)!.chans[ch].readSeq
    expect(await log.mark([list[0].id])).toBe(1)
    const c = b.servers.views.view(room)!.chans[ch]
    expect([c.pings, c.readSeq]).toEqual([1, readSeq])
    expect(b.servers.views.view(room)!.seq).toBe((await b.store.room(room))!.lastSeq)
  })
})
