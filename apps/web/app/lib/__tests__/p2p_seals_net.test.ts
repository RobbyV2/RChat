import { afterEach, describe, expect, test } from 'bun:test'
import { signDeviceCert2 } from '../p2p/acl/binding'
import { RULES_VERSION } from '../p2p/acl/rules'
import { buildEvent2, SEAL, type ChainFields } from '../p2p/event_v2'
import { type Wire } from '../p2p/event_v1'
import { keyId, newKeyPair, type KeyPair } from '../p2p/keys'
import { chainKey } from '../p2p/dag'
import { STORAGE_FULL_TEXT } from '../p2p/dm'
import { sealState } from '../p2p/server/seals'
import type { ServerCtx } from '../p2p/server/context'
import { stored as receiveStored } from '../p2p/server/receive'
import {
  deliver,
  general,
  Hub,
  joinWithCode,
  limits,
  makeMember,
  ManualClock,
  planOf,
  pump,
  restart,
  stopAll,
  stopMember,
  type Member,
} from './p2p_server_net'

afterEach(stopAll)

const rowOf = async (m: Member, room: string, body: string) =>
  (await m.servers.loadChannel(room, general(m, room))).messages.find(x => x.body === body)

// Delivers an event as sync does: the wire checks, admission and storage, then what follows
// storing (the seals among it).
const arrive = async (m: Member, room: string, wire: Wire, now: number) => {
  const v = await m.servers.check(room, wire)
  if (!v.ok) return 'malformed'
  const ins = await m.servers.receive.insert(room, v.id, v.wire, now)
  await receiveStored(m.servers as unknown as ServerCtx, room, [ins], 'push')
  return ins.status
}

const seals = async (m: Member, room: string) =>
  (await m.store.db.getAll('events')).filter(r => r.room === room && r.type === SEAL)

// Fail a write on one device at the same boundary as an IndexedDB quota abort.
function withFullStore<T>(
  m: Member,
  refuse: (store: string, row: { type?: string; vouched?: boolean }) => boolean,
  run: () => Promise<T>
) {
  const put = IDBObjectStore.prototype.put
  IDBObjectStore.prototype.put = function (row, key) {
    if (this.transaction.db.name === m.store.db.name && refuse(this.name, row)) {
      this.transaction.abort()
      throw new DOMException('full', 'QuotaExceededError')
    }
    return put.call(this, row, key)
  }
  return run().finally(() => {
    IDBObjectStore.prototype.put = put
  })
}

describe('seals', () => {
  test('verified once covered, pending within the wait, unverified after it; nothing before rules 6', () => {
    expect(sealState({ vouched: true, receivedAt: 0 }, 6, 10, 100)).toBe('verified')
    expect(sealState({ receivedAt: 0 }, 6, 99, 100)).toBe('pending')
    expect(sealState({ receivedAt: 0 }, 6, 100, 100)).toBe('unverified')
    expect(sealState({ receivedAt: 0 }, 5, 100, 100)).toBeUndefined()
  })

  test("a member's messages show pending until its seal comes, then verified, on both sides", async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Ann', clock)
    const b = await makeMember(hub, 'Ben', clock)
    const room = await a.servers.create('Sealed')
    await joinWithCode(clock, a, room, b)
    const ch = general(a, room)
    await a.servers.messages.send(room, { ch, body: 'one' })
    await a.servers.messages.send(room, { ch, body: 'two' })
    await pump(clock, async () => (await rowOf(b, room, 'two')) !== undefined, 'Ben got them', 100)
    expect((await rowOf(b, room, 'one'))?.seal).toBe('pending')
    expect(await seals(a, room)).toEqual([])
    // One seal within sealMs covers both.
    await clock.advance(limits(a).server.sealMs)
    await pump(
      clock,
      async () => (await rowOf(b, room, 'one'))?.seal === 'verified',
      'Ben sees them sealed',
      100
    )
    expect((await rowOf(b, room, 'two'))?.seal).toBe('verified')
    expect((await rowOf(a, room, 'one'))?.seal).toBe('verified')
    expect((await seals(a, room)).length).toBe(1)
    // A seal shows no row.
    const bodies = (await b.servers.loadChannel(room, ch)).messages.map(x => x.body)
    expect(bodies.filter(x => x === 'one' || x === 'two')).toEqual(['one', 'two'])
  })

  test('the latest local deletion is sealed after a quota failure and a restart', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    let a = await makeMember(hub, 'Ann', clock)
    const b = await makeMember(hub, 'Ben', clock)
    const room = await a.servers.create('Recovered')
    await joinWithCode(clock, a, room, b)
    const ch = general(a, room)
    const other = await b.servers.messages.send(room, { ch, body: 'neighbor' })
    await pump(
      clock,
      async () => (await rowOf(a, room, 'neighbor'))?.seal === 'verified',
      'neighbor sealed'
    )
    const keep = await a.servers.messages.send(room, { ch, body: 'keep' })
    const gone = await a.servers.messages.send(room, { ch, body: 'remove' })
    const removal = await withFullStore(
      a,
      (store, row) => store === 'events' && row.type === SEAL,
      async () => {
        const id = await a.servers.messages.redact(room, gone)
        await pump(
          clock,
          async () => !!(await b.store.db.get('events', id)),
          'pending deletion delivered',
          100
        )
        expect((await rowOf(b, room, 'remove'))?.id).toBe(gone)
        return id
      }
    )
    expect(a.servers.storageFull).toBe(true)
    stopMember(a)
    a = await restart(hub, a, clock)
    await pump(
      clock,
      async () => !!(await b.store.db.get('events', removal))?.vouched,
      'recovered seal delivered',
      500
    )
    for (const m of [a, b]) {
      expect(await rowOf(m, room, 'remove')).toBeUndefined()
      expect((await rowOf(m, room, 'keep'))?.seal).toBe('verified')
      expect((await rowOf(m, room, 'neighbor'))?.id).toBe(other)
      expect((await m.store.db.get('events', keep))?.wire.c).not.toBeNull()
    }
  }, 60_000)

  test('storage recovery retries an ordinary post without another send', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Ann', clock)
    const b = await makeMember(hub, 'Ben', clock)
    const room = await a.servers.create('Retry')
    await joinWithCode(clock, a, room, b)
    await withFullStore(
      a,
      (store, row) => store === 'events' && row.type === SEAL,
      async () => {
        await a.servers.messages.send(room, { ch: general(a, room), body: 'waiting' })
        await pump(clock, () => a.servers.storageFull, 'seal hits quota', 500)
        expect((await rowOf(a, room, 'waiting'))?.seal).toBe('pending')
      }
    )
    await pump(
      clock,
      async () => (await rowOf(b, room, 'waiting'))?.seal === 'verified',
      'seal retried',
      500
    )
    expect(a.servers.storageFull).toBe(false)
  }, 60_000)

  test('a stored seal finishes marking its chain after a restart without signing again', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    let a = await makeMember(hub, 'Ann', clock)
    const b = await makeMember(hub, 'Ben', clock)
    const room = await a.servers.create('Interrupted')
    await joinWithCode(clock, a, room, b)
    const ch = general(a, room)
    await a.servers.messages.send(room, { ch, body: 'keep' })
    const target = await a.servers.messages.send(room, { ch, body: 'remove' })
    await withFullStore(
      a,
      (store, row) => store === 'events' && row.vouched === true,
      async () => {
        await a.servers.messages.redact(room, target)
        expect((await seals(a, room)).length).toBe(1)
        expect((await a.store.db.get('events', target))?.vouched).toBeUndefined()
      }
    )
    stopMember(a)
    a = await restart(hub, a, clock)
    await pump(
      clock,
      async () => (await rowOf(b, room, 'keep'))?.seal === 'verified',
      'recipient sees seal',
      100
    )
    for (const m of [a, b]) {
      expect((await rowOf(m, room, 'keep'))?.seal).toBe('verified')
      expect(await rowOf(m, room, 'remove')).toBeUndefined()
      expect((await m.store.db.get('events', target))?.wire.c).toBeNull()
      expect((await seals(m, room)).length).toBe(1)
    }
  }, 60_000)

  test('a restart without a local outbox entry at the device head never signs it', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    let a = await makeMember(hub, 'Ann', clock)
    const room = await a.servers.create('No receipt')
    const id = await a.servers.messages.send(room, { ch: general(a, room), body: 'unconfirmed' })
    stopMember(a)
    await a.store.db.delete('outbox', id)
    a = await restart(hub, a, clock)
    await clock.advance(limits(a).server.sealWaitMs)
    expect(await seals(a, room)).toEqual([])
    expect((await rowOf(a, room, 'unconfirmed'))?.seal).toBe('unverified')
  })

  test('an outbox quota abort rolls back the post and its local signing position', async () => {
    const clock = new ManualClock()
    const a = await makeMember(new Hub(), 'Ann', clock)
    const room = await a.servers.create('Atomic')
    const ch = general(a, room)
    const chain = chainKey(room, keyId(a.node.author()!.dk.pk))
    const before = await a.store.db.get('meta', chain)
    await withFullStore(
      a,
      store => store === 'outbox',
      async () => {
        const result = await a.servers.messages
          .send(room, { ch, body: 'uncommitted' })
          .catch(e => e.message)
        expect(result).toBe(STORAGE_FULL_TEXT)
      }
    )
    expect(await a.store.db.get('meta', chain)).toEqual(before)
    expect(await rowOf(a, room, 'uncommitted')).toBeUndefined()
    await a.servers.messages.send(room, { ch, body: 'saved' })
    await pump(
      clock,
      async () => (await rowOf(a, room, 'saved'))?.seal === 'verified',
      'saved normally'
    )
  })

  test('sealAfter messages are sealed at once, and leaving seals what is left', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Ann', clock)
    const b = await makeMember(hub, 'Ben', clock)
    const room = await a.servers.create('Many')
    await joinWithCode(clock, a, room, b)
    limits(b).server.sealAfter = 3
    const ch = general(b, room)
    for (const body of ['x1', 'x2', 'x3']) await b.servers.messages.send(room, { ch, body })
    await pump(clock, async () => (await seals(b, room)).length === 1, 'a seal after three', 10)
    await b.servers.messages.send(room, { ch, body: 'last' })
    await b.servers.roles.leave(room)
    expect((await seals(b, room)).length).toBe(2)
    await pump(
      clock,
      async () => (await rowOf(a, room, 'last'))?.seal === 'verified',
      'the last one sealed',
      100
    )
  })

  test('a message no seal covers shows unverified after the wait; a seal that comes first vouches for it when it comes', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    let a = await makeMember(hub, 'Ann', clock)
    const room = await a.servers.create('Unsealed')
    // Someone whose events are delivered by hand.
    const ik: KeyPair = newKeyPair()
    const dk: KeyPair = newKeyPair()
    const x = { ik, dk, a: keyId(ik.pk), dev: keyId(dk.pk) }
    const sign = (t: string, L: 'a' | 'c', c: Record<string, unknown>, f: ChainFields) => {
      const out = buildEvent2(x, room, t, L, c, f, clock.now(), RULES_VERSION)
      return { id: out.id, wire: out.wire as unknown as Wire }
    }
    const emit = (
      a.servers as unknown as {
        emit: (room: string, t: string, make: () => Record<string, unknown>) => Promise<string>
      }
    ).emit.bind(a.servers)
    await emit(room, 'add', () => ({ to: x.a }))
    const ap = async () => (await planOf(a, room, 'mark')).ap
    const join = sign(
      'join',
      'a',
      { idb: { ik: x.a, dcert: signDeviceCert2(x.ik, room, x.a, x.dev) } },
      { seq: 0, ap: await ap() }
    )
    expect(await deliver(a, room, join.wire, clock.now())).toBe('new')
    const ch = general(a, room)
    const one = sign('msg', 'c', { body: 'unsealed', ch }, { seq: 1, ap: await ap() })
    expect(await arrive(a, room, one.wire, clock.now())).toBe('new')
    expect((await rowOf(a, room, 'unsealed'))?.seal).toBe('pending')
    await clock.advance(limits(a).server.sealWaitMs)
    expect((await rowOf(a, room, 'unsealed'))?.seal).toBe('unverified')
    // The seal comes before the second message it covers.
    const two = sign('msg', 'c', { body: 'late', ch }, { seq: 2, ap: await ap(), cprev: one.id })
    const seal = sign(SEAL, 'c', {}, { seq: 3, ap: await ap(), cprev: two.id })
    expect(await arrive(a, room, seal.wire, clock.now())).toBe('new')
    expect((await rowOf(a, room, 'unsealed'))?.seal).toBe('unverified')
    a = await restart(hub, a, clock)
    expect(await arrive(a, room, two.wire, clock.now())).toBe('new')
    await pump(
      clock,
      async () => (await rowOf(a, room, 'unsealed'))?.seal === 'verified',
      'both vouched for',
      100
    )
    expect((await rowOf(a, room, 'late'))?.seal).toBe('verified')

    const targets: string[] = []
    const off = a.servers.onAimed(ids => targets.push(...ids))
    const removal = sign(
      'redact',
      'c',
      { target: two.id, ch },
      { seq: 4, ap: await ap(), cprev: seal.id }
    )
    expect(await arrive(a, room, removal.wire, clock.now())).toBe('new')
    await clock.advance(limits(a).server.sealWaitMs)
    expect((await rowOf(a, room, 'late'))?.body).toBe('late')
    expect(targets).toEqual([])
    const confirmed = sign(SEAL, 'c', {}, { seq: 5, ap: await ap(), cprev: removal.id })
    expect(await arrive(a, room, confirmed.wire, clock.now())).toBe('new')
    expect(await arrive(a, room, confirmed.wire, clock.now())).toBe('dup')
    expect(targets).toEqual([two.id])
    expect(await rowOf(a, room, 'late')).toBeUndefined()
    expect((await a.store.db.get('events', two.id))?.wire.c).toBeNull()
    off()
  })

  test('a message its seal leaves out goes from every member, nobody is struck, and a restart reads the same; two seals that disagree fork their device', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    let a = await makeMember(hub, 'Ann', clock)
    const b = await makeMember(hub, 'Ben', clock)
    const room = await a.servers.create('Relayed')
    await joinWithCode(clock, a, room, b)
    // Someone who sends its events to Ann and to Ben, the forged one among them.
    const ik: KeyPair = newKeyPair()
    const dk: KeyPair = newKeyPair()
    const x = { ik, dk, a: keyId(ik.pk), dev: keyId(dk.pk) }
    const sign = (
      t: string,
      L: 'a' | 'c',
      c: Record<string, unknown>,
      f: ChainFields,
      ts = clock.now()
    ) => {
      const out = buildEvent2(x, room, t, L, c, f, ts, RULES_VERSION)
      return { id: out.id, wire: out.wire as unknown as Wire }
    }
    const emit = (
      a.servers as unknown as {
        emit: (room: string, t: string, make: () => Record<string, unknown>) => Promise<string>
      }
    ).emit.bind(a.servers)
    await emit(room, 'add', () => ({ to: x.a }))
    await pump(
      clock,
      async () =>
        (await planOf(b, room, 'mark')).ap.join() === (await planOf(a, room, 'mark')).ap.join(),
      'Ben has the add',
      100
    )
    const ap = async () => (await planOf(a, room, 'mark')).ap
    const join = sign(
      'join',
      'a',
      { idb: { ik: x.a, dcert: signDeviceCert2(x.ik, room, x.a, x.dev) } },
      { seq: 0, ap: await ap() }
    )
    const both = async (e: { wire: Wire }) => {
      expect(await arrive(a, room, e.wire, clock.now())).toBe('new')
      expect(await arrive(b, room, e.wire, clock.now())).toBe('new')
    }
    await both(join)
    const ch = general(a, room)
    const at = await ap()
    const real = sign('msg', 'c', { body: 'real', ch }, { seq: 1, ap: at })
    const forged = sign('msg', 'c', { body: 'forged', ch }, { seq: 1, ap: at }, clock.now() + 1)
    const shown = async (m: Member) =>
      (await m.servers.loadChannel(room, general(m, room))).messages
        .map(r => r.body)
        .filter(t => t === 'real' || t === 'forged' || t.startsWith('x '))
        .sort()
    // Reordered for Ben: the forged one first.
    expect(await arrive(a, room, real.wire, clock.now())).toBe('new')
    expect(await arrive(a, room, forged.wire, clock.now())).toBe('new')
    expect(await arrive(b, room, forged.wire, clock.now())).toBe('new')
    expect(await arrive(b, room, real.wire, clock.now())).toBe('new')
    // Unsealed, both show on both members: nothing is decided yet.
    expect(await shown(a)).toEqual(['forged', 'real'])
    expect(await shown(b)).toEqual(['forged', 'real'])
    const seal = sign(SEAL, 'c', {}, { seq: 2, ap: at, cprev: real.id })
    await both(seal)
    for (const m of [a, b]) {
      expect(await shown(m)).toEqual(['real'])
      expect((await rowOf(m, room, 'real'))?.seal).toBe('verified')
      for (const l of m.servers.sync.linksOf(room)) expect(l.session.strikes).toBe(0)
    }
    // Later messages of the device show: it isn't forked.
    const later = sign('msg', 'c', { body: 'x later', ch }, { seq: 3, ap: at, cprev: seal.id })
    await both(later)
    expect(await shown(b)).toEqual(['real', 'x later'])
    a = await restart(hub, a, clock)
    expect(await shown(a)).toEqual(['real', 'x later'])
    // Two seals its identity signed that disagree: the device is forked where they part.
    const other = sign(
      'msg',
      'c',
      { body: 'x other', ch },
      { seq: 3, ap: at, cprev: seal.id },
      clock.now() + 2
    )
    const sealA = sign(SEAL, 'c', {}, { seq: 4, ap: at, cprev: later.id })
    const sealB = sign(SEAL, 'c', {}, { seq: 4, ap: at, cprev: other.id }, clock.now() + 3)
    for (const e of [sealA, other, sealB]) await both(e)
    expect(await shown(a)).toEqual(['real'])
    expect(await shown(b)).toEqual(['real'])
  }, 60_000)
})
