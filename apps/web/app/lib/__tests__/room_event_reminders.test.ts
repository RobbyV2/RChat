import { test, expect, afterEach } from 'bun:test'
import { Hub, ManualClock, makeMember, joinWithCode, pump, stopAll } from './p2p_server_net'
import { testAccount } from './test_account'
import { createPeerFixture } from './peer_fixture'
import { testClock, waitUntil } from './helpers/test_clock'
import { peerChannelView, peerServerView } from './helpers/server_view'
import { drain, memoryStorage } from './fixtures'
import type { Servers } from '../p2p/server'
import type { EventWrite } from '../p2p/room_events'

afterEach(() => {
  stopAll()
  memoryStorage.clear()
})

test('a signed scheduled stage, updates, start and end reach the other member', async () => {
  const hub = new Hub()
  const clock = new ManualClock()
  const alice = await makeMember(hub, 'Alice', clock)
  const bob = await makeMember(hub, 'Bob', clock)
  const room = await alice.servers.create('Guild')
  await joinWithCode(clock, alice, room, bob)
  const ch = await alice.servers.addChannel(room, 'Hall', { kind: 'voice' })
  const details = {
    title: 'Town hall',
    description: 'Ask us anything',
    starts_at: Math.floor(clock.now() / 1000) + 3600,
    ends_at: null,
  }
  const live = () => true
  const owner = alice.servers.roomEvents
  const reader = bob.servers.roomEvents
  await owner.write(room, { action: 'create', ch, details }, live)
  const mine = await owner.list(room)
  expect(mine.manageable).toContain(ch)
  expect(mine.events).toHaveLength(1)
  const id = mine.events[0].id
  await pump(
    clock,
    async () => (await reader.list(room)).events[0]?.id === id,
    'the stage schedule',
    500,
    3000
  )
  expect((await reader.list(room)).manageable).toEqual([])
  await expect(reader.write(room, { action: 'cancel', id, ch }, live)).rejects.toThrow('moderator')
  await owner.write(
    room,
    { action: 'edit', ch, id, details: { ...details, title: 'New title' } },
    live
  )
  await pump(
    clock,
    async () => (await reader.list(room)).events[0]?.title === 'New title',
    'edited event',
    500,
    3000
  )
  const plan = { config: { iceServers: [] }, declared: [], hidesIp: false }
  for (const member of [alice, bob]) {
    member.servers.voice.media = {
      async join() {},
      sync() {},
      setMediaChoices() {},
      leave() {},
      async onSignal() {},
    }
    await member.servers.voice.join(room, ch, { plan, muted: false })
  }
  expect(bob.servers.voice.myRights().speak).toBe(true)
  await owner.write(room, { action: 'start', ch, id }, live)
  await pump(
    clock,
    async () => (await reader.list(room)).events[0]?.status === 'live',
    'live event',
    500,
    3000
  )
  await pump(clock, () => !bob.servers.voice.myRights().speak, 'speaker-only stage', 500, 3000)
  expect(bob.servers.voice.myRights().video).toBe(false)
  expect(alice.servers.voice.myRights().speak).toBe(true)
  await owner.write(room, { action: 'end', ch, id }, live)
  await pump(
    clock,
    async () => (await reader.list(room)).events[0]?.status === 'ended',
    'ended event',
    500,
    3000
  )
  await pump(clock, () => bob.servers.voice.myRights().speak, 'open floor', 500, 3000)
  expect((await reader.list(room)).events[0].v).toBe(4)
})

test('the identity timer fires without an open dialog and never crosses accounts or local identities', async () => {
  const now = 10_000
  const clock = testClock(now * 1000)
  const ch = 'chan123456A',
    id = 'event12345A',
    room = 'club'
  const row: EventWrite = {
    ch,
    id,
    v: 1,
    ts: now * 1000,
    op: 'creation',
    by: 'mod',
    starts: now + 350,
    title: 'Town hall',
    desc: '',
    status: 'scheduled',
  }
  const alerts: string[] = []
  const owner = testAccount('alice')
  const main = createPeerFixture(owner, 'alice')
  const alt = owner.identities.add('work')
  const bob = createPeerFixture(testAccount('bob'), 'bob')
  const remote = createPeerFixture(testAccount('alice', 'https://two.test'), 'alice')
  const apps = [main, alt, bob, remote]
  const view = peerServerView(room, 'shared public key', {
    channels: [peerChannelView(ch, 'Stage', 'voice')],
  })
  const service = {
    voice: { current: () => null },
    roomEvents: { list: async () => ({ events: [{ ...row }], manageable: [] }) },
  } as unknown as Servers
  try {
    apps.forEach((app, i) => {
      app.put.servers(service)
      app.p2pHost.alert = a => alerts.push(i + '/' + a.name)
      app.useP2p.setState({
        account: app.owner.store.getState().me!.username,
        me: 'shared public key',
        enabled: true,
        servers: { [room]: view },
      })
    })
    const book = main.scheduledStages
    book.interest(room, ch, id, true)
    await drain()
    for (const [index, app] of apps.entries()) {
      const entries = await app.scheduledStages.list(room)
      expect(entries.events[0]?.mine).toBe(index === 0)
    }
    clock.advance(349999)
    await drain()
    expect(alerts).toEqual([])
    clock.advance(1)
    await waitUntil(() => alerts.length === 1, 'due reminder', 1000)
    expect(alerts).toEqual(['0/Scheduled for now'])
    const updated = (seq: number) => main.useP2p.setState({ servers: { [room]: { ...view, seq } } })
    updated(2)
    await drain()
    expect(alerts).toHaveLength(1)
    row.status = 'live'
    row.op = 'start'
    updated(3)
    await waitUntil(() => alerts.length === 2, 'stage started', 1000)
    expect(alerts[1]).toBe('0/Live now')
    updated(4)
    await drain()
    expect(alerts).toHaveLength(2)
    row.status = 'ended'
    updated(5)
    await drain()
    expect(
      memoryStorage.getItem(
        'rchat_room_events:' +
          JSON.stringify([owner.conn.origin, 'alice', main.localId, 'shared public key'])
      )
    ).toBeNull()
  } finally {
    for (const app of apps) app.put.servers(null)
  }
})

function reminders(list: (room: string) => Promise<EventWrite[]>) {
  const clock = testClock(10_000_000)
  const app = createPeerFixture(testAccount('sam'), 'sam')
  const alerts: string[] = []
  const ch = 'chan123456A'
  const id = 'event12345A'
  const server = (room: string, seq = 0) =>
    peerServerView(room, 'sam-key', { channels: [peerChannelView(ch, 'Stage', 'voice')], seq })
  app.put.servers({
    voice: { current: () => null },
    roomEvents: { list: async (room: string) => ({ events: await list(room), manageable: [] }) },
  } as unknown as Servers)
  app.p2pHost.alert = a => alerts.push(a.body)
  app.useP2p.setState({
    account: 'sam',
    me: 'sam-key',
    enabled: true,
    servers: { slow: server('slow'), fast: server('fast') },
  })
  return {
    clock,
    alerts,
    app,
    interest: (room: string, on = true) => app.scheduledStages.interest(room, ch, id, on),
    update: (room: string, seq: number) =>
      app.useP2p.setState(s => ({ servers: { ...s.servers, [room]: server(room, seq) } })),
  }
}

const eventIn = (room: string): EventWrite => ({
  ch: 'chan123456A',
  id: 'event12345A',
  v: 1,
  ts: 9_000_000,
  op: 'creation',
  by: 'mod',
  starts: 10_001,
  title: room,
  desc: '',
  status: 'scheduled',
})

test('a stalled peer log cannot delay a different reminder or undo a later opt-out', async () => {
  const slow = Promise.withResolvers<EventWrite[]>()
  let scans = 0
  const { clock, alerts, app, interest, update } = reminders(async room => {
    if (room === 'fast') return [eventIn(room)]
    ++scans
    return slow.promise
  })
  try {
    interest('slow')
    interest('fast')
    await drain()
    for (let i = 1; i < 20; i++) update('slow', i)
    clock.advance(1000)
    await drain()
    expect(alerts).toEqual(['fast'])
    expect(scans).toBe(1)
    interest('slow', false)
    slow.resolve([eventIn('slow')])
    await drain()
    expect(alerts).toEqual(['fast'])
    expect((await app.scheduledStages.list('slow')).events[0].mine).toBe(false)
    expect((await app.scheduledStages.list('fast')).events[0].mine).toBe(true)
  } finally {
    app.put.servers(null)
  }
})

test('a failed delivery stamp retries without suppressing or repeating the reminder', async () => {
  const { clock, alerts, app, interest, update } = reminders(async room => [eventIn(room)])
  const write = memoryStorage.setItem
  try {
    interest('fast')
    await drain()
    memoryStorage.setItem = (key, value) => {
      if (key.startsWith('rchat_room_events:')) throw new Error('Storage full')
      write(key, value)
    }
    clock.advance(1000)
    await drain()
    expect(alerts).toEqual(['fast'])
    update('fast', 1)
    await drain()
    expect(alerts).toEqual(['fast'])
    memoryStorage.setItem = write
    clock.advance(30000)
    await drain()
    app.useP2p.setState({ reader: true })
    app.useP2p.setState({ reader: false })
    await drain()
    expect(alerts).toEqual(['fast'])
  } finally {
    memoryStorage.setItem = write
    app.put.servers(null)
  }
})

test('a failed peer lookup retries only as the active writer and respects expiry', async () => {
  let offline = true
  const { clock, alerts, app, interest } = reminders(async room => {
    if (offline) throw new Error('Cannot read yet')
    return [eventIn(room)]
  })
  try {
    interest('fast')
    await drain()
    app.useP2p.setState({ reader: true })
    clock.advance(30000)
    await drain()
    expect(alerts).toEqual([])
    app.useP2p.setState({ reader: false })
    await drain()
    offline = false
    clock.advance(30000)
    await drain()
    expect(alerts).toEqual(['fast'])
    app.useP2p.setState({ reader: true })
    clock.advance(7200000)
    app.useP2p.setState({ reader: false })
    await drain()
    expect((await app.scheduledStages.list('fast')).events[0].mine).toBe(false)
    expect(alerts).toEqual(['fast'])
  } finally {
    app.put.servers(null)
  }
})

test('a cancellation arriving during the deadline check supersedes the old scheduled page', async () => {
  const stalled = Promise.withResolvers<EventWrite[]>()
  let reads = 0
  const { clock, alerts, app, interest, update } = reminders(async room => {
    ++reads
    if (reads === 1) return [eventIn(room)]
    if (reads === 2) return stalled.promise
    return [{ ...eventIn(room), status: 'cancelled' }]
  })
  try {
    interest('fast')
    await drain()
    clock.advance(1000)
    await drain()
    expect(reads).toBe(2)
    update('fast', 1)
    stalled.resolve([eventIn('fast')])
    await drain()
    expect(reads).toBe(3)
    expect(alerts).toEqual([])
    expect((await app.scheduledStages.list('fast')).events).toEqual([])
  } finally {
    app.put.servers(null)
  }
})
