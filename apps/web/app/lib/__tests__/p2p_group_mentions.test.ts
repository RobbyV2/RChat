import { expect, test } from 'bun:test'
import { Hub, ManualClock } from './p2p_net'
import {
  general,
  joinWithCode,
  makeMember,
  pump,
  signed,
  eventually,
  limits,
} from './p2p_server_net'
import type { CoreV2 } from '../p2p/event_v2'
import type { ServerArrival } from '../p2p/server/types'
import { LIMITS } from '../p2p/content'
import { groupRows, groupTargets, shownGroups, signedRoles } from '../p2p/group_mentions'
import { groupPillKeys } from '../group_pings'
import { listedIn } from '../p2p/inbox_source'
import { PING_LOG, pingEntry, type PingRec, type PingWorld } from '../p2p/inbox'
import { PingLog } from '../p2p/ping_log'
import { EMPTY_NOTIFY, setSuppress } from '../notify'

test('signed groups reach current members, with personal mentions and replies taking precedence', async () => {
  const clock = new ManualClock()
  const hub = new Hub()
  const a = await makeMember(hub, 'Alice', clock)
  const b = await makeMember(hub, 'Bob', clock)
  const c = await makeMember(hub, 'Carol', clock)
  await c.node.addContact(await b.node.myCard())
  await pump(clock, () => b.node.contact(c.node.ik)?.state === 'incoming', 'contact request')
  await b.node.accept(c.node.ik)
  await pump(clock, () => c.node.contact(b.node.ik)?.state === 'mutual', 'contact accepted')
  const room = await a.servers.create('Mentions')
  const ch = general(a, room)
  await joinWithCode(clock, a, room, b)
  await joinWithCode(clock, a, room, c)
  const crew = await a.servers.roles.createRole(room, { name: 'Crew', bits: 0, color: 0x42aaff })
  const staff = await a.servers.roles.createRole(room, { name: 'Staff', bits: 0, color: null })
  await a.servers.roles.editRole(room, crew, { ment: true })
  await a.servers.roles.assignRole(room, c.node.ik, crew)
  await pump(
    clock,
    () =>
      b.servers.views.view(room)?.roles.some(r => r.id === crew && r.mentionable) === true &&
      c.servers.views.view(room)?.myRoles?.includes(crew) === true,
    'both members see the role'
  )
  const arrived = new Map<string, ServerArrival>()
  c.servers.onArrive(x => arrived.set(x.rec.id, x))
  const group = await b.servers.messages.send(room, { ch, body: '@everyone @here @Crew @Staff' })
  const direct = await b.servers.messages.send(room, { ch, body: '@Carol @Crew' })
  const root = await c.servers.messages.send(room, { ch, body: 'Which channel?' })
  await pump(
    clock,
    async () => !!(await b.store.event(root)) && !!(await a.store.event(root)),
    'the question arrives'
  )
  const reply = await b.servers.messages.send(room, { ch, body: '@Crew', reply: root })
  const thread = await a.servers.messages.send(room, { ch, body: '@here @Crew', thread: root })
  await pump(
    clock,
    () => [group, direct, reply, thread].every(id => arrived.has(id)),
    'all four messages arrive'
  )
  expect(arrived.get(group)?.ping).toBe('role')
  expect(arrived.get(group)?.addressed).toEqual(['role'])
  expect(arrived.get(direct)?.ping).toBe('mention')
  expect(arrived.get(reply)?.ping).toBe('reply')
  expect(arrived.get(thread)?.ping).toBeNull()
  const rows = (await c.servers.loadChannel(room, ch)).messages
  expect(rows.find(m => m.id === group)?.group_mentions).toEqual([{ kind: 'role', role_id: crew }])
  const code = (await c.store.event(group))?.wire.c as Record<string, unknown>
  expect(code.roles).toEqual([crew])
  expect(code.everyone).toBeUndefined()
  expect(code.here).toBeUndefined()
  expect(code.roles).not.toContain(staff)
  const threadContent = (await c.store.event(thread))?.wire.c as Record<string, unknown>
  expect(threadContent.here).toBeUndefined()
  expect(threadContent.roles).toBeUndefined()
  await a.servers.roles.editRole(room, crew, { ment: false })
  await pump(
    clock,
    () => b.servers.views.view(room)?.roles.find(r => r.id === crew)?.mentionable === false,
    'role is no longer mentionable'
  )
  const off = await b.servers.messages.send(room, { ch, body: '@Crew' })
  await pump(clock, () => arrived.has(off), 'the text still arrives')
  expect(arrived.get(off)?.ping).toBeNull()

  // A blocked author can still reach the room through another member.
  await c.node.block(b.node.ik)
  const before = c.servers.views.view(room)!.chans[ch]
  const blocked = await b.servers.messages.send(room, { ch, body: '@Carol' })
  await pump(
    clock,
    () => c.servers.views.view(room)!.chans[ch].unread > before.unread,
    'the relayed room message'
  )
  expect(Boolean(await c.store.event(blocked))).toBe(true)
  expect(c.servers.views.view(room)!.chans[ch].pings).toBe(before.pings)
  expect(arrived.has(blocked)).toBe(false)
}, 90_000)

test('signed @here stops at this device’s arrival deadline, and old text stays ordinary text', async () => {
  const clock = new ManualClock()
  const hub = new Hub()
  const a = await makeMember(hub, 'Alice', clock)
  let received: number | null = null
  const b = await makeMember(hub, 'Bob', clock, {
    servers: { clock: { now: () => received ?? clock.now(), set: clock.set, clear: clock.clear } },
  })
  const room = await a.servers.create('Delivery')
  const ch = general(a, room)
  await joinWithCode(clock, a, room, b)
  const arrivals = new Map<string, ServerArrival>()
  b.servers.onArrive(x => arrivals.set(x.rec.id, x))
  const link = a.servers.sync.linksOf(room).find(l => l.ik === b.node.ik)!
  let prev: { id: string; seq: number } | undefined
  const post = async (content: Record<string, unknown>, delay: number) => {
    const m = await signed(
      a,
      room,
      'msg',
      { ch, ...content },
      {
        ts: clock.now() + (prev?.seq ?? 0) + 1,
        ...(prev ? { seq: prev.seq + 1, cprev: prev.id } : {}),
      }
    )
    prev = { id: m.id, seq: (m.wire.ev as unknown as CoreV2).seq }
    received = m.wire.ev.ts + delay
    await link.session.send({ t: 'spush', room, ev: m.wire })
    await eventually(() => arrivals.has(m.id), 'the signed message arrives')
    const row = arrivals.get(m.id)!.rec
    expect(row.receivedAt - row.effTs).toBe(delay)
    return m.id
  }
  const timely = await post({ body: '@here', here: true }, LIMITS.lateMs)
  const late = await post({ body: '@here', here: true }, LIMITS.lateMs + 1)
  const old = await post({ body: '@here' }, 1)
  const code = await post({ body: '`@here`', here: true }, 1)
  expect(arrivals.get(timely)?.ping).toBe('here')
  expect(arrivals.get(late)?.ping).toBeNull()
  expect(arrivals.get(old)?.ping).toBeNull()
  expect(arrivals.get(code)?.ping).toBeNull()
  const rows = (await b.servers.loadChannel(room, ch)).messages
  expect(rows.find(m => m.id === timely)?.late).toBe(false)
  expect(rows.find(m => m.id === late)?.late).toBe(true)
  expect(rows.find(m => m.id === old)?.body).toBe('@here')
  expect(rows.find(m => m.id === old)?.group_mentions).toBeUndefined()
  const unauthorized = await signed(b, room, 'msg', { ch, body: '@here', here: true })
  const toOwner = b.servers.sync.linksOf(room).find(l => l.ik === a.node.ik)!
  await toOwner.session.send({ t: 'spush', room, ev: unauthorized.wire })
  await eventually(async () => !!(await a.store.event(unauthorized.id)), 'text from a member')
  const refused = (await a.servers.loadChannel(room, ch)).messages.find(
    m => m.id === unauthorized.id
  )
  expect(refused?.body).toBe('@here')
  expect(refused?.group_mentions).toBeUndefined()
}, 60_000)

test('encrypted mention records keep role IDs sealed, and reading a newly held role preserves personal counters', async () => {
  const clock = new ManualClock()
  const hub = new Hub()
  const a = await makeMember(hub, 'Alice', clock)
  const b = await makeMember(hub, 'Bob', clock)
  const room = await a.servers.create('Local encrypted storage')
  const ch = general(a, room)
  await joinWithCode(clock, a, room, b)
  const crew = await a.servers.roles.createRole(room, { name: 'Crew', bits: 0, color: null })
  await a.servers.setStore(room, true)
  await pump(clock, () => b.store.sealing.room(room), 'the room stores new events encrypted')
  const log = new PingLog({ store: b.store, dms: b.dms, servers: b.servers })
  const received = new Set<string>()
  b.servers.onArrive(m => {
    if (m.ping || m.groups) {
      received.add(m.rec.id)
    }
  })
  const personal = await a.servers.messages.send(room, { ch, body: '@Bob' })
  const role = await a.servers.messages.send(room, { ch, body: '@Crew' })
  await pump(
    clock,
    () => received.has(personal) && received.has(role),
    'the personal and role messages'
  )
  const raw = (await b.store.sealing.stored.get('meta', PING_LOG)) as {
    list: Record<string, unknown>[]
  }
  const stored = raw.list.find(p => p.id === role)!
  expect(ArrayBuffer.isView(stored.box)).toBe(true)
  expect('kind' in stored || 'groups' in stored || 'uncounted' in stored).toBe(false)
  expect(JSON.stringify(raw)).not.toContain(crew)
  expect((await log.read()).list.find(p => p.id === role)).toMatchObject({
    kind: 'role',
    groups: { everyone: false, here: false, roles: [crew] },
    uncounted: true,
  })
  await a.servers.roles.assignRole(room, b.node.ik, crew)
  await pump(
    clock,
    () => b.servers.views.view(room)?.myRoles?.includes(crew) === true,
    'Bob now holds Crew'
  )
  const held = await a.servers.messages.send(room, { ch, body: '@Crew still has a meeting' })
  await pump(clock, () => received.has(held), 'the member receives a role they hold')
  const kept = (await log.read()).list.find(p => p.id === held)
  expect(kept?.uncounted).toBe(true)
  expect(b.servers.views.view(room)!.chans[ch].pings).toBe(1)
  expect(await log.mark([held])).toBe(1)
  expect(await log.mark([role])).toBe(1)
  expect(b.servers.views.view(room)!.chans[ch].pings).toBe(1)
  expect(await log.mark([personal])).toBe(1)
  expect(b.servers.views.view(room)!.chans[ch].pings).toBe(0)
  limits(b).inbox.pingsKept = 2
  const recent: string[] = []
  for (const body of ['First @Crew', 'Second @Crew', 'Third @Crew'])
    recent.push(await a.servers.messages.send(room, { ch, body }))
  await pump(
    clock,
    () => recent.every(id => received.has(id)),
    'three mentions arrive past the log limit'
  )
  expect((await log.read()).list.length).toBe(2)
  await a.servers.roles.revokeRole(room, b.node.ik, crew)
  await pump(
    clock,
    () => b.servers.views.view(room)?.myRoles?.includes(crew) === false,
    'Bob leaves Crew'
  )
  expect(b.servers.views.view(room)!.chans[ch].pings).toBe(0)
  log.stop()
}, 60_000)

test('each declaration is bounded, authorized, present in the text, and rendered with its stable role id', () => {
  const roles = Array.from({ length: 25 }, (_, i) => ({
    id: `role-${i}`,
    name: `Role${i}`,
    mentionable: true,
  }))
  const full = groupTargets(roles.map(r => '@' + r.name).join(' '), false, false, roles)
  expect(full.roles).toEqual(roles.slice(0, 20).map(r => r.id))
  expect(signedRoles(roles.map(r => r.id))).toEqual([])
  const groups = shownGroups(
    '@Role0 `@Role1` @everyone @here',
    { here: false, roles: roles.slice(0, 2) },
    false
  )
  expect(groups).toEqual({ everyone: false, here: false, roles: ['role-0'] })
  expect(groupPillKeys(groupRows(groups), roles)).toBe('role0\trrole-0')
})

test('the encrypted inbox follows current roles and keeps personal pings when group notifications are suppressed', () => {
  const p: PingRec = {
    id: 'm',
    room: 'room',
    ch: 'ch',
    kind: 'role',
    actor: 'a',
    at: 1,
    seq: 2,
    emoji: null,
    target: null,
    seen: false,
    groups: { here: false, everyone: false, roles: ['crew'] },
    uncounted: true,
  }
  const w: PingWorld = {
    dms: new Map(),
    readSeq: new Map(),
    contacts: new Set(),
    blocked: new Set(),
    servers: {
      room: {
        name: 'Room',
        me: 'join',
        myRoles: [],
        roles: [{ id: 'crew', name: 'Crew' }],
        channels: [{ id: 'ch', name: 'general' }],
      },
    },
  }
  const view = { kind: 'mentions', place: null, unread: true } as const
  expect(listedIn(view, w, EMPTY_NOTIFY)(p)).toBe(false)
  const member = { ...w, servers: { room: { ...w.servers.room, myRoles: ['crew'] } } }
  expect(listedIn(view, member, EMPTY_NOTIFY)(p)).toBe(true)
  expect(
    pingEntry(p, member, 'Alice', { content: '@Crew', media: null, mediaSpoiler: false }).role
  ).toBe('Crew')
  const suppress = setSuppress(EMPTY_NOTIFY, { kind: 'p2ps', room: 'room' }, 'roles', true)
  expect(listedIn(view, member, suppress)(p)).toBe(false)
  expect(listedIn({ ...view, unread: false }, member, suppress)(p)).toBe(true)
  expect(listedIn(view, member, suppress)({ ...p, groups: undefined, kind: 'mention' })).toBe(true)
  expect(listedIn(view, { ...member, blocked: new Set(['a']) }, EMPTY_NOTIFY)(p)).toBe(false)
})
