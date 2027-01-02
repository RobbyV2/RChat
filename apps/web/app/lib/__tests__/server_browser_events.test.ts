import { expect, test } from 'bun:test'
import { ops, type RoomEvent, type RoomEventPage } from '../api/gen'
import { isUnsupported } from '../place/feature'
import { featureOf, HostedAccount, P2pIdentity } from '../place/holder'
import { HostedServer, P2pRoom } from '../place/place'
import { hostedStage, roomEvents } from '../place/room_events'
import { serverCards } from '../place/server_cards'
import { Secret } from '../secret'
import { nextScheduled, scheduleFor } from '../server_browser/events'
import { visibleBlocks, type PreviewLayout } from '../server_browser/preview'
import { me, drain, serverAnswer, summary, textChannel } from './fixtures'
import { answerOp } from './helpers/api_stub'
import { peerChannelView, peerServerView } from './helpers/server_view'
import { testClock } from './helpers/test_clock'
import { createPeerFixture } from './peer_fixture'
import { testAccount } from './test_account'

const eventLayout: PreviewLayout = {
  v: 1,
  blocks: [{ kind: 'events', audience: 'members', size: 'small' }],
}

function event(id: number, title: string, start: number, channel = 1): RoomEvent {
  return {
    server: 'club',
    id,
    channel_id: channel,
    title,
    description: 'Not for the card',
    starts_at: start,
    ends_at: null,
    created_at: 1,
    created_by: 'alice',
    started_at: null,
    interested: 33,
    mine: true,
    status: 'scheduled',
    can_manage: true,
  }
}

function hosted() {
  const account = testAccount('bob', 'https://event-card.test')
  const voice = { ...textChannel(1), kind: 'voice' as const }
  const club = serverAnswer('club', {
    channels: [
      voice,
      { ...voice, id: 2, restrict_view: true },
      { ...voice, id: 3, sensitive: true },
      textChannel(4),
    ],
  })
  answerOp(account.api, ops.get_server, () => club)
  account.store.setState(s => ({
    me: me('bob', { servers: [summary('club')] }),
    settings: { ...s.settings, room_events: true },
    servers: { club },
  }))
  const source = featureOf(serverCards, HostedAccount.of(account))
  if (isUnsupported(source)) throw new Error(source.line)
  const facts = () => source.get().cards[0].facts
  return { account, facts, club, place: HostedServer.open(account, 'club') }
}

test('only the next available, future schedule contributes display fields', () => {
  const stages = [
    event(1, 'Hidden', 102, 2),
    event(2, 'Starting now', 100),
    event(3, 'Later', 1000),
    event(4, 'Invalid time', Number.MAX_SAFE_INTEGER),
    event(5, 'Soon', 300),
  ].map(hostedStage)
  const live = { ...stages[0], channel: '1', status: 'live' as const }
  const cancelled = { ...live, status: 'cancelled' as const }
  expect(
    nextScheduled(
      [...stages, live, cancelled],
      100,
      id => id === '1',
      text => text.toUpperCase()
    )
  ).toEqual({
    title: 'SOON',
    channel: '1',
    startsAt: 300,
  })
  expect(
    nextScheduled(
      stages,
      1000,
      () => true,
      text => text
    )
  ).toBeNull()
})

test('the hosted card shares the viewer’s schedule and advances without another request', async () => {
  const clock = testClock(100_000)
  const { account, facts, place } = hosted()
  let requests = 0
  answerOp(account.api, ops.server_events, () => {
    ++requests
    return {
      events: [
        event(1, 'Restricted', 101, 2),
        event(2, 'Sensitive', 102, 3),
        event(3, 'Text', 103, 4),
        event(4, 'Unknown', 104, 9),
        event(5, 'First', 110),
        event(6, 'Second', 120),
      ],
      next: null,
      manageable: [1],
    }
  })
  const guest = visibleBlocks(eventLayout, facts(), 'invite', s => s)
  expect(guest).toEqual([])
  const [block] = visibleBlocks(eventLayout, facts(), 'members', s => s)
  if (block.kind !== 'events') throw new Error('Missing event block')
  expect(block.size).toBe('small')
  expect(requests).toBe(0)
  const { schedule } = block
  expect(scheduleFor(place)()).toBe(schedule)
  const received: string[] = []
  const stop = schedule.subscribe(() => {
    const next = schedule.get()
    if (next) received.push(next.title)
  })
  const sidebar = roomEvents(place).state.subscribe(() => {})
  try {
    await drain()
    expect(requests).toBe(1)
    expect(schedule.get()).toEqual({ title: 'First', startsAt: 110, channel: '1' })
    expect(schedule.get()).toBe(schedule.get())
    clock.advance(10_000)
    expect(received.at(-1)).toBe('Second')
    expect(requests).toBe(1)
    account.store.setState({ streamer: true })
    expect(schedule.get()).toBeNull()
    expect(scheduleFor(place)()).toBeUndefined()
    account.store.setState({ streamer: false, channelLabelEpoch: 2 })
    expect(schedule.get()).toBeNull()
    expect(scheduleFor(place)()).toBeUndefined()
  } finally {
    sidebar()
    stop()
  }
})

test('no room access means no schedule, and a stale hosted page cannot restore it', async () => {
  testClock(100_000)
  const { account, place, club } = hosted()
  const pending = Promise.withResolvers<RoomEventPage>()
  answerOp(account.api, ops.server_events, () => pending.promise)
  const schedule = scheduleFor(place)()!
  const stop = schedule.subscribe(() => {})
  try {
    await drain()
    account.store.setState({
      servers: { club: { ...club, channels: club.channels.slice(1) } },
    })
    expect(scheduleFor(place)()).toBeUndefined()
    pending.resolve({ events: [event(1, 'Stale', 120)], manageable: [], next: null })
    await drain()
    expect(schedule.get()).toBeNull()
    account.store.setState({ servers: { club }, guest: true })
    expect(scheduleFor(place)()).toBeUndefined()
    account.store.setState(s => ({ guest: false, settings: { ...s.settings, room_events: false } }))
    expect(scheduleFor(place)()).toBeUndefined()
  } finally {
    stop()
  }
})

test('a personal viewing warning or a replaced login invalidates cached event links', async () => {
  testClock(100_000)
  const { account, facts } = hosted()
  const before = facts()
  const target = account.viewing.instanceTarget(account.store.getState(), 'club', 1)!
  const schedule = before.schedule!()!
  answerOp(account.api, ops.server_events, () => ({
    events: [event(1, 'Reading', 200)],
    manageable: [],
    next: null,
  }))
  const stop = schedule.subscribe(() => {})
  try {
    await drain()
    expect(schedule.get()?.title).toBe('Reading')
    account.viewing.markPersonally(target, true)
    expect(schedule.get()).toBeNull()
    expect(before.schedule?.()).toBeUndefined()
    account.viewing.markPersonally(target, false)
    await drain()
    expect(schedule.get()?.title).toBe('Reading')
    account.store.setState({ token: Secret.of('replacement-login') })
    expect(schedule.get()).toBeNull()
    expect(before.schedule?.()).toBeUndefined()
    expect(facts().schedule?.()).not.toBe(schedule)
  } finally {
    stop()
    account.viewing.markPersonally(target, false)
  }
})

test('a private P2P card requires an open voice room and the original identity', async () => {
  testClock(100_000)
  const account = testAccount('bob', 'https://peer-card.test')
  const app = createPeerFixture(account, 'bob')
  const place = P2pRoom.open(app, 'club')
  const hall = peerChannelView('1', 'Hall', 'voice')
  const club = peerServerView('club', 'key', {
    channels: [hall, { ...hall, id: '2', everyoneSees: false }, { ...hall, id: '3', gone: true }],
    about: { icon: 'letter', text: null, preview: { revision: 1, layout: eventLayout } },
  })
  app.useP2p.setState({ enabled: true, account: 'bob', me: 'key', servers: { club } })
  app.scheduledStages.list = async () => ({
    events: [event(1, 'Hidden', 105, 2), event(2, 'Gone', 110, 3), event(3, 'Public', 150)].map(
      hostedStage
    ),
    manageable: [],
  })
  const source = featureOf(serverCards, P2pIdentity.of(app))
  if (isUnsupported(source)) throw new Error(source.line)
  const card = source.get().cards[0]
  const [block] = visibleBlocks(card.preview!.layout, card.facts, 'members', text => text)
  if (block.kind !== 'events') throw new Error('Missing schedule')
  const schedule = block.schedule
  const stop = schedule.subscribe(() => {})
  try {
    await drain()
    expect(schedule.get()).toEqual({ title: 'Public', startsAt: 150, channel: '1' })
    app.useP2p.setState({ me: 'replaced' })
    await drain()
    expect(schedule.get()).toBeNull()
    expect(card.facts.schedule?.()).toBeUndefined()
    expect(scheduleFor(place)()).not.toBe(schedule)
    app.useP2p.setState({ servers: { club: { ...club, awaitingAcl: true } } })
    expect(scheduleFor(place)()).toBeUndefined()
    app.useP2p.setState({ servers: { club }, reader: true })
    expect(scheduleFor(place)()).toBeUndefined()
  } finally {
    stop()
  }
})
