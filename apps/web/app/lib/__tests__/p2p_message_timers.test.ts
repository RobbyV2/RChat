import { beforeAll, describe, expect, test } from 'bun:test'
import { loadPerms } from './helpers/perms'
import { ManualTime } from '../clock'
import { deadlineList } from '../deadline_list'
import { postTimer, validTimerSetting } from '../message_timer'
import { unload } from '../perms'
import { previewTimer } from '../place/timer'
import { b64u, randomBytes } from '../p2p/canonical'
import { expiresMs, mayKeepCopy } from '../p2p/disappear'
import { readPings } from '../p2p/ping_log'
import { blockCount, hashBytes } from '../p2p/hashing'
import { dumpBytes, filesSize, parseDump } from '../p2p/transfer'
import type { EventRecord } from '../p2p/db'
import { madeHere } from '../photo_details'
import { AGREED } from '../p2p/limits'
import { AclWorld, TestReplica } from './p2p_acl_world'
import {
  bodies,
  deliver,
  eventually,
  general,
  Hub,
  joinWithCode,
  makeMember,
  ManualClock,
  pump,
  restart,
  signed,
  stopMember,
} from './p2p_server_net'

beforeAll(() => loadPerms())

const solo = async () => {
  const clock = new ManualClock()
  const hub = new Hub()
  const a = await makeMember(hub, 'Alice', clock)
  const room = await a.servers.create('Book club')
  return { a, hub, clock, room, ch: general(a, room) }
}

describe('message timers', () => {
  test('only a supported duration or an explicit zero can change a rule', () => {
    for (const value of [undefined, null, false, '300', -1, 1, 300.1, NaN, Infinity])
      expect(validTimerSetting(value)).toBe(false)
    expect(validTimerSetting(0)).toBe(true)
    const roles = [0, 86_400, 300, 3_600]
    expect(postTimer(0, [0, 1, 3], i => roles[i])).toBe(3_600)
    expect(postTimer(300, [0, 1, 3], i => roles[i])).toBe(300)
    expect(postTimer(0, [0], i => roles[i])).toBe(0)
    expect(expiresMs(60_000, 20_000, 300)).toBe(320_000)
    expect(expiresMs(20_000, 60_000, 300)).toBe(320_000)
  })

  test('a message box drawn before the rules are loaded has no estimate yet', async () => {
    const estimate = () => previewTimer({ disappear_seconds: 300 }, [], [])
    unload()
    try {
      expect(estimate()).toBe(0)
    } finally {
      await loadPerms()
    }
    expect(estimate()).toBe(300)
  })

  test('one wake for a mixed page, including a duration longer than a browser timeout', () => {
    const clock = new ManualTime()
    const now = clock.now() / 1000
    let rows = [
      {},
      { expires_at: now - 1 },
      { expires_at: now + 300 },
      { expires_at: now + 2_592_000 },
    ]
    const page = deadlineList(clock, () => {
      rows = page.live(rows)
    })
    rows = page.live(rows)
    expect(rows).toHaveLength(3)
    expect(clock.pending).toBe(1)
    clock.advance(300_000)
    expect(rows).toHaveLength(2)
    clock.advance(2_592_000_000 - 300_000)
    expect(rows).toEqual([{}])
    expect(clock.pending).toBe(0)
  })

  test('a concurrent clear loses to a timer, an observed clear wins, a rename preserves it', () => {
    const w = new AclWorld({ model: false, agreed: AGREED })
    w.genesis('O1', ['O'])
    w.channel('O1')
    w.ok('O2', 'device_add')
    const ap = w.heads()
    const ch = { id: 'c0', name: 'general' }
    w.ok('O1', 'channel', { ...ch, disappear_seconds: 300 }, { ap })
    w.ok('O2', 'channel', { ...ch, disappear_seconds: 0 }, { ap })
    w.ok('O1', 'channel', { ...ch, name: 'new' })
    w.ok('O1', 'channel', { ...ch, disappear_seconds: 'off' })
    const seconds = () => w.state().facts.channels.get('c0')?.disappear_seconds
    expect(seconds()).toBe(300)
    const replica = new TestReplica(AGREED)
    for (const ev of [...w.all].reverse()) replica.receive(ev)
    expect(replica.state().facts.channels.get('c0')?.disappear_seconds).toBe(300)
    w.ok('O1', 'channel', { ...ch, disappear_seconds: 0 })
    expect(seconds()).toBeUndefined()
  })

  test('sender roles apply independently of the reader, mentions and channel policy', async () => {
    const { a, clock, hub, room, ch } = await solo()
    const b = await makeMember(hub, 'Bob', clock)
    await joinWithCode(clock, a, room, b)
    const crew = await a.servers.roles.createRole(room, { name: 'Crew', bits: 0, color: null })
    const day = await a.servers.roles.createRole(room, { name: 'Day', bits: 0, color: null })
    await a.servers.roles.assignRole(room, b.node.ik, crew)
    await a.servers.roles.assignRole(room, b.node.ik, day)
    await a.servers.roles.editRole(room, crew, { disappear_seconds: 300 })
    await a.servers.roles.editRole(room, day, { disappear_seconds: 86_400 })
    await a.servers.roles.editRole(room, crew, { name: 'Readers' })
    await pump(
      clock,
      () => {
        const view = b.servers.views.view(room)
        return (
          view?.myRoles?.length === 2 &&
          view.roles.some(r => r.name === 'Readers' && r.disappear_seconds === 300)
        )
      },
      'Bob has both rules'
    )
    await expect(b.servers.roles.editRole(room, crew, { disappear_seconds: 0 })).rejects.toThrow()
    await expect(
      b.servers.emitter.editChannel(room, ch, { disappear_seconds: 300 })
    ).rejects.toThrow()
    const other = await a.servers.messages.send(room, { ch, body: '@Readers' })
    expect((await a.store.event(other))?.disappearAt).toBeUndefined()
    const live = new Set<string>()
    a.servers.onArrive(arrival => {
      if (arrival.ping === 'mention') live.add(arrival.rec.id)
    })
    const msg = await b.servers.messages.send(room, { ch, body: 'Hi @Alice' })
    const row = (await b.store.event(msg))!
    expect(row.disappearAt).toBe(Math.min(row.wire.ev.ts, row.receivedAt) + 300_000)
    await pump(clock, () => live.has(msg), 'the live mention arrives')
    expect((await readPings(a.store)).list.some(p => p.id === msg)).toBe(false)
    expect(a.servers.views.view(room)?.chans[ch]?.pings ?? 0).toBe(0)
    expect((await a.store.event(msg))?.disappearAt).toBe(row.disappearAt)
    await a.servers.roles.revokeRole(room, b.node.ik, crew)
    await a.servers.emitter.editChannel(room, ch, { disappear_seconds: 3_600 })
    await pump(
      clock,
      () => {
        const v = b.servers.views.view(room)
        return v?.channels[0]?.disappear_seconds === 3_600 && !v.myRoles?.includes(crew)
      },
      'the channel rule and role removal arrive'
    )
    const later = await b.servers.messages.send(room, { ch, body: 'next post' })
    const next = (await b.store.event(later))!
    expect(next.disappearAt).toBe(Math.min(next.wire.ev.ts, next.receivedAt) + 3_600_000)
    expect((await b.store.event(msg))?.disappearAt).toBe(row.disappearAt)
  }, 90_000)

  test('a missing or exaggerated hint cannot extend the timer at the signed position', async () => {
    const { a, clock, room, ch } = await solo()
    await a.servers.emitter.editChannel(room, ch, { disappear_seconds: 300 })
    const first = await signed(
      a,
      room,
      'msg',
      { ch, body: 'no hint' },
      { ts: clock.now() + 10_000 }
    )
    expect(await deliver(a, room, first.wire, clock.now())).toBe('new')
    expect((await a.store.event(first.id))?.disappearAt).toBe(clock.now() + 300_000)
    const next = await signed(
      a,
      room,
      'msg',
      { ch, body: 'bad hint', exp: 86_400 },
      {
        ts: clock.now() + 10_001,
        seq: first.seq + 1,
        cprev: first.id,
      }
    )
    expect(await deliver(a, room, next.wire, clock.now())).toBe('new')
    expect((await a.store.event(next.id))?.disappearAt).toBe(clock.now() + 300_000)
  }, 60_000)

  test('a root received last shortens an already-held reply and its earlier edit', async () => {
    const { a, clock, room, ch } = await solo()
    await a.servers.emitter.editChannel(room, ch, { disappear_seconds: 300 })
    const root = await signed(a, room, 'msg', { ch, body: 'root' }, { ts: clock.now() })
    clock.t += 20_000
    const reply = await signed(
      a,
      room,
      'msg',
      { ch, body: 'reply', thread: root.id },
      {
        ts: clock.now(),
        seq: root.seq + 1,
        cprev: root.id,
      }
    )
    const edit = await signed(
      a,
      room,
      'edit',
      { ch, body: 'later', target: reply.id },
      {
        ts: clock.now(),
        seq: reply.seq + 1,
        cprev: reply.id,
      }
    )
    for (const entry of [reply, edit, root])
      expect(await deliver(a, room, entry.wire, clock.now())).toBe('new')
    for (const entry of [root, reply, edit])
      expect((await a.store.event(entry.id))?.disappearAt).toBe(clock.now() + 280_000)
  }, 60_000)

  test('a durable copy waits for the post and its thread root, even before a timer propagates', async () => {
    const { a, room, ch } = await solo()
    const rootId = await a.servers.messages.send(room, { ch, body: 'root' })
    const root = (await a.store.event(rootId))!
    const reply = { ...root, id: 'reply', thread: root.id }
    const edit = { ...root, id: 'edit', target: reply.id }
    const rows = new Map<string, EventRecord>([[reply.id, reply]])
    const get = async (id: string) => rows.get(id)
    expect(await mayKeepCopy(edit, get)).toBe(false)
    rows.set(root.id, { ...root, disappearAt: Number.MAX_SAFE_INTEGER })
    expect(await mayKeepCopy(edit, get)).toBe(false)
    rows.set(root.id, { ...root, room: 'another' })
    expect(await mayKeepCopy(edit, get)).toBe(false)
    rows.set(root.id, root)
    expect(await mayKeepCopy(edit, get)).toBe(true)
  }, 60_000)

  test('a transfer omits timed bodies and files but keeps an independent use of the same file', async () => {
    const { a, clock, room, ch } = await solo()
    const db = a.store.db
    const upload = async (byte: number) => {
      const bytes = new Uint8Array(31).fill(byte)
      const file = await hashBytes(bytes)
      await a.dms.blobs.putOwn(madeHere(new Blob([bytes])), file)
      return { h: file.h, size: file.size, blocks: 1, name: 'notes.txt', mime: 'text/plain' }
    }
    const shared = await upload(11)
    const secret = await upload(12)
    const lasting = await a.servers.messages.send(room, { ch, body: 'public', att: [shared] })
    await a.servers.emitter.editChannel(room, ch, { disappear_seconds: 300 })
    const post = await a.servers.messages.send(room, { ch, body: 'private', att: [secret, shared] })
    const edit = await a.servers.messages.edit(room, post, 'new private')
    const dump = await parseDump(await dumpBytes(db, clock.now()))
    const rows = dump.stores.get('events')!.map(r => r.value as EventRecord)
    expect(rows.find(r => r.id === lasting)?.wire.c).not.toBeNull()
    for (const id of [post, edit]) {
      const header = rows.find(r => r.id === id)!
      expect(header.wire.c).toBeNull()
      expect(header.atts).toBeUndefined()
      expect(header.expired).toBe(true)
      expect(dump.stores.get('outbox')?.some(r => (r.value as { id: string }).id === id)).toBe(
        false
      )
    }
    expect(await filesSize(db)).toBe(shared.size)
    clock.t = (await a.store.event(post))!.disappearAt!
    await clock.advance(0)
    await eventually(async () => !!(await a.store.event(post))?.expired, 'the deadline passes')
    expect(await db.get('blobs', secret.h)).toBeUndefined()
    expect((await db.get('blobs', shared.h))?.done).toBe(true)
    expect(await bodies(a, room, ch)).toEqual(['public'])
  }, 60_000)

  test('deadline removes root, thread, edits, reactions, files, index and outbox without another post', async () => {
    const { a, clock, room, ch } = await solo()
    await a.servers.emitter.editChannel(room, ch, { disappear_seconds: 300 })
    const h = b64u(randomBytes(32))
    const att = { h, size: 10, blocks: blockCount(10), name: 'draft.txt', mime: 'text/plain' }
    const id = await a.servers.messages.send(room, { ch, body: 'draft', att: [att] })
    const row = (await a.store.event(id))!
    const end = row.disappearAt!
    await a.servers.emitter.editChannel(room, ch, { disappear_seconds: 0 })
    clock.t += 20_000
    const edit = await a.servers.messages.edit(room, id, 'private revision')
    const pin = await a.servers.messages.pin(room, id, true)
    const reaction = await a.servers.messages.react(room, id, '✅', true)
    const reply = await a.servers.messages.send(room, { ch, body: 'in thread', thread: id })
    const quote = await a.servers.messages.send(room, { ch, body: 'public reply', reply: id })
    const visible = (await a.servers.loadChannel(room, ch)).messages
    expect(visible.find(m => m.id === quote)?.reply?.body).toBeNull()
    expect(visible.find(m => m.id === id)?.expiresAt).toBe(Math.floor(end / 1000))
    for (const key of [id, edit, pin, reaction, reply])
      expect((await a.store.event(key))?.disappearAt).toBe(end)
    expect((await a.servers.views.loadPins(room, ch)).map(m => m.id)).toEqual([id])
    const search = async () =>
      (
        await a.servers.search({
          room,
          ch,
          q: 'revision',
          from: null,
          hasFile: false,
          beforeTs: null,
          afterTs: null,
        })
      ).hits
    expect(await search()).toHaveLength(1)
    // Wall clock moved while the tab was asleep. Reads fail closed before a sweep.
    clock.t = end
    expect(await bodies(a, room, ch)).toEqual(['public reply'])
    expect(await a.servers.loadThread(room, id)).toBeNull()
    expect(await a.servers.views.loadPins(room, ch)).toEqual([])
    expect(await search()).toEqual([])
    await expect(a.servers.messages.edit(room, id, 'restore')).rejects.toThrow()
    await clock.advance(0)
    await eventually(async () => !!(await a.store.event(id))?.expired, 'timer removes bodies')
    for (const key of [id, edit, pin, reaction, reply]) {
      const r = (await a.store.event(key))!
      expect(r.expired).toBe(true)
      expect(r.wire.c).toBeNull()
      expect(await a.store.db.get('outbox', key)).toBeUndefined()
    }
    expect(await a.store.db.getAllFromIndex('events', 'att', h)).toEqual([])
    const keys = await a.store.db.getAllKeys('search', IDBKeyRange.bound([room], [room, []]))
    expect(keys.some(k => k[2] === id || k[2] === edit)).toBe(false)
    expect(await deliver(a, room, row.wire, clock.now())).toBe('dup')
    expect((await a.store.event(id))?.wire.c).toBeNull()
  }, 60_000)

  test('a followed post and subsequent edits expire together in the receiving channel', async () => {
    const { a, hub, clock, room, ch } = await solo()
    const b = await makeMember(hub, 'Bob', clock)
    await joinWithCode(clock, a, room, b)
    const dst = await b.servers.create('Shelf')
    const other = general(b, dst)
    await a.servers.emitter.setAnnouncement(room, ch, { on: true })
    await pump(
      clock,
      () => b.servers.views.view(room)?.channels[0].announcement === true,
      'the source allows follows',
      100
    )
    await b.servers.emitter.editChannel(dst, other, { disappear_seconds: 3_600 })
    const follow = await b.servers.subscriptions.followChannel(room, ch, dst, other)
    const id = await a.servers.messages.send(room, { ch, body: 'opening times' })
    await a.servers.messages.publish(room, id, true)
    const copy = async () =>
      (await b.servers.loadChannel(dst, other)).messages.find(m => m.follow?.id === follow)
    await pump(clock, async () => !!(await copy()), 'delivered', 100)
    const post = (await copy())!
    const end = (await b.store.event(post.id))!.disappearAt!
    await b.servers.emitter.editChannel(dst, other, { disappear_seconds: 0 })
    await a.servers.messages.edit(room, id, 'opening times changed')
    await pump(clock, async () => (await copy())?.body === 'opening times changed', 'updated', 100)
    const edit = (await copy())!.follow!.edit!
    expect((await b.store.event(edit))?.disappearAt).toBe(end)
    clock.t = end
    await clock.advance(0)
    await eventually(async () => !!(await b.store.event(edit))?.expired, 'copy edit expires')
    expect(await copy()).toBeUndefined()
    expect((await b.store.event(post.id))?.wire.c).toBeNull()
    expect(await bodies(a, room, ch)).toEqual(['opening times changed'])
    stopMember(b)
    const again = await restart(hub, b, clock)
    await clock.advance(5_000)
    expect(await bodies(again, dst, other)).toEqual([])
  }, 90_000)

  test('a restart restores a missing deadline on the root, its reply and its edit before opening history', async () => {
    const { a, hub, clock, room, ch } = await solo()
    await a.servers.emitter.editChannel(room, ch, { disappear_seconds: 300 })
    const id = await a.servers.messages.send(room, { ch, body: 'before shutdown' })
    await a.servers.emitter.editChannel(room, ch, { disappear_seconds: 0 })
    const reply = await a.servers.messages.send(room, { ch, thread: id, body: 'reply' })
    const edit = await a.servers.messages.edit(room, reply, 'revision')
    const end = (await a.store.event(id))!.disappearAt!
    stopMember(a)
    clock.t = end + 10_000
    for (const key of [id, reply, edit]) {
      const row = (await a.store.event(key))!
      delete row.disappearAt
      await a.store.db.put('events', row)
    }
    const again = await restart(hub, a, clock)
    expect(await bodies(again, room, ch)).toEqual([])
    for (const key of [id, reply, edit]) {
      const row = await again.store.event(key)
      expect(row?.expired).toBe(true)
      expect(row?.wire.c).toBeNull()
      expect(row?.disappearAt).toBe(end)
    }
  }, 60_000)
})
