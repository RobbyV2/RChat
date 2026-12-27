import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { NotifyMe, EventTime } from '../../components/room/room_event_card'
import { RoomEventsDialog } from '../../components/room/room_events_dialog'
import { EventStage } from '../../components/room/room_event_stage'
import { AccountProvider } from '../client/react'
import { ops, type RoomEvent, type RoomEventPage } from '../api/gen'
import { entryOf } from '../inbox'
import { untilFor } from '../inbox_source'
import { HostedServer, P2pRoom } from '../place/place'
import {
  changeEvent,
  hostedStage,
  joinEventRoom,
  openRoom,
  peerSchedules,
  roomEvents,
  saveEvent,
} from '../place/room_events'
import { featuredEvent, type EventList } from '../room_events'
import { createPeerFixture } from './peer_fixture'
import { peerServerView, peerChannelView } from './helpers/server_view'
import type { AlertInput } from '../notices'
import { testAccount } from './test_account'
import { answerOp } from './helpers/api_stub'
import { drain, me, serverDetail, summary, textChannel, user } from './fixtures'

function setup(name: string, origin = 'https://events.test') {
  const account = testAccount(name, origin)
  account.store.setState(s => ({
    me: me(name, { servers: [summary('club')] }),
    servers: { club: serverDetail('club', { channels: [{ ...textChannel(1), kind: 'voice' }] }) },
    settings: { ...s.settings, room_events: true },
    guest: false,
  }))
  return HostedServer.open(account, 'club')
}
function item(patch: Partial<RoomEvent> = {}): RoomEvent {
  return {
    id: 7,
    server: 'club',
    channel_id: 1,
    title: 'Open mic',
    description: '',
    starts_at: 4000,
    ends_at: null,
    created_at: 1,
    created_by: 'alice',
    started_at: null,
    interested: 2,
    mine: false,
    status: 'scheduled',
    can_manage: true,
    ...patch,
  }
}
const page = (e: RoomEvent): RoomEventPage => ({ events: [e], next: null, manageable: [1] })

test('same room and event numbers on two accounts stay independent, including late pages', async () => {
  const a = setup('sam', 'https://one.test')
  const b = setup('sam', 'https://two.test')
  const late = Promise.withResolvers<RoomEventPage>()
  let requests = 0
  answerOp(a.account.api, ops.server_events, () => {
    ++requests
    return late.promise
  })
  answerOp(b.account.api, ops.server_events, () => page(item({ title: 'Second account' })))
  const first = roomEvents(a).state
  const second = roomEvents(b).state
  const stops = [first, first, second].map(s => s.subscribe(() => {}))
  try {
    await drain()
    expect(requests).toBe(1)
    expect(second.get().events.map(e => e.title)).toEqual(['Second account'])
    a.account.lifetime.endSession()
    late.resolve(page(item({ mine: true })))
    await drain()
    expect(first.get().events).toEqual([])
    expect(second.get().events[0].mine).toBe(false)
    b.account.store.setState(s => ({ settings: { ...s.settings, room_events: false } }))
    expect(second.get().events).toEqual([])
  } finally {
    stops.forEach(stop => stop())
  }
})

test('a hosted event rescheduled across the cursor appears only at its new time', async () => {
  const place = setup('ann')
  answerOp(place.account.api, ops.server_events, req =>
    req.query?.cursor
      ? page(item({ starts_at: 9000, title: 'Rescheduled', mine: true }))
      : { events: [item(), item({ id: 8, starts_at: 6000 })], manageable: [1], next: 'more' }
  )
  const source = roomEvents(place).state
  const off = source.subscribe(() => {})
  try {
    await drain()
    expect(source.get().events.map(e => [e.id, e.starts_at, e.mine])).toEqual([
      ['8', 6000, false],
      ['7', 9000, true],
    ])
  } finally {
    off()
  }
})

test('a channel moderator role change clears hosted controls while permissions reload', async () => {
  const place = setup('ann')
  const { store, api } = place.account
  const late = Promise.withResolvers<RoomEventPage>()
  answerOp(api, ops.server_events, () => page(item()))
  const source = roomEvents(place).state
  const off = source.subscribe(() => {})
  try {
    await drain()
    expect(source.get().manageable).toEqual(['1'])
    answerOp(api, ops.server_events, () => late.promise)
    store.setState(s => ({ servers: { club: { ...s.servers.club, my_role_ids: [] } } }))
    expect(source.get().manageable).toEqual([])
    expect(source.get().events).toEqual([])
    late.resolve({ events: [item({ can_manage: false })], manageable: [], next: null })
    await drain()
    expect(source.get().events[0].canManage).toBe(false)
  } finally {
    late.resolve(page(item()))
    off()
  }
})

test('hosted controls use the account of their room and ignore a stale subscription result', async () => {
  const place = setup('bob')
  const { account } = place
  const calls: string[] = []
  const details = { title: 'New title', description: '', starts_at: 5000, ends_at: null }
  answerOp(account.api, ops.create_event, req => {
    calls.push('create/' + req.path.id)
    expect(req.body).toEqual(details)
    return item()
  })
  answerOp(account.api, ops.edit_event, req => {
    calls.push('edit/' + req.path.id)
    expect(req.body?.ends_at).toBeNull()
    return item()
  })
  answerOp(account.api, ops.start_event, req => {
    calls.push('start/' + req.path.id)
    expect(req.body).toEqual({ event_id: 7, notify: 'interested' })
    return item({ status: 'live' })
  })
  answerOp(account.api, ops.end_event, req => {
    calls.push('end/' + req.path.id)
    return { ok: true }
  })
  answerOp(account.api, ops.cancel_event, req => {
    calls.push('cancel/' + req.path.id)
    return { ok: true }
  })
  answerOp(account.api, ops.stop_notifying, req => {
    calls.push('stop/' + req.path.id)
    return { mine: false, interested: 1 }
  })
  const e = hostedStage(item())
  await saveEvent(place, '1', details)
  await saveEvent(place, '1', details, e.id)
  await changeEvent(place, { ...e, mine: true }, 'interest')
  await changeEvent(place, e, 'start')
  await changeEvent(place, { ...e, status: 'live' }, 'end')
  await changeEvent(place, e, 'cancel')
  expect(calls).toEqual(['create/1', 'edit/7', 'stop/7', 'start/1', 'end/1', 'cancel/7'])
  const late = Promise.withResolvers<{ mine: boolean; interested: number }>()
  answerOp(account.api, ops.notify_me, () => late.promise)
  const result = changeEvent(place, e, 'interest')
  const before = account.store.getState().roomEventsRev
  account.lifetime.endSession()
  late.resolve({ mine: true, interested: 2 })
  await expect(result).rejects.toThrow()
  expect(account.store.getState().roomEventsRev).toBe(before)
})

test('event alerts reach only their signed-in recipient and leave friend marks alone', () => {
  const place = setup('bob')
  const { store } = place.account
  const alerts: string[] = []
  store.setState({ alertFrom: alert => alerts.push(alert.body) })
  const ev = {
    type: 'inbox' as const,
    server: 'club',
    channel_id: 1,
    id: 7,
    what: 'started',
    title: 'Open mic',
    username: 'bob',
  }
  store.getState().applyWsEvent({ ...ev, username: 'alice' })
  store.getState().applyWsEvent({ ...ev, server: 'other' })
  expect(alerts).toEqual([])
  store.getState().applyWsEvent(ev)
  expect(alerts).toEqual(['Open mic'])
  expect(store.getState().eventInboxRev).toBe(1)
  const entry = entryOf('instance', {
    source: 'event',
    id: 7,
    kind: 'event_started',
    created_at: 3,
    expires_at: null,
    unread: true,
    actor: user('alice'),
    scope: 'c1',
    server: 'club',
    server_name: 'Club',
    channel_name: 'Main',
    content: 'Open mic',
    message_id: null,
    thread_root_id: null,
    emoji: null,
    role: null,
    media_filename: null,
  })
  expect(untilFor(undefined, [entry])).toEqual({ events: 7, groups: 0, friends: 0, pings: 0 })
})

test('event card offers opt in and opt out, and never offers reminders on a live stage', () => {
  const place = setup('bob')
  const show = (patch: Partial<RoomEvent>) => {
    const event = hostedStage(item(patch))
    return renderToStaticMarkup(
      <AccountProvider session={place.account}>
        <EventTime event={event} now={400} />
        <NotifyMe event={event} place={place} />
      </AccountProvider>
    )
  }
  expect(show({})).toContain('Notify me')
  expect(show({ mine: true })).toContain('Stop notifying')
  expect(show({})).toContain('2 interested')
  expect(show({ status: 'live' })).not.toContain('Notify me')
  expect(show({ status: 'live' })).toContain('Live now')
})

test('the events dialog only offers management to a moderator of the selected room', () => {
  const place = setup('bob')
  const stage = hostedStage(item({ starts_at: Math.floor(place.account.time.now() / 1000) + 600 }))
  const source = roomEvents(place).state
  const initial = source.initial
  const show = (canManage: boolean, live = false) => {
    source.initial = () => ({
      busy: false,
      manageable: canManage ? ['1'] : [],
      events: [{ ...stage, status: live ? 'live' : 'scheduled', canManage }],
    })
    return renderToStaticMarkup(
      <AccountProvider session={place.account}>
        <RoomEventsDialog place={place} channel="1" />
      </AccountProvider>
    )
  }
  try {
    const member = show(false)
    const moderator = show(true)
    expect(member).toContain('Notify me')
    expect(member).not.toContain('Join room')
    expect(show(false, true)).toContain('Join room')
    place.account.store.setState({ voice: { server: 'club', channelId: 1 } })
    expect(show(true)).toContain('Alert interested members')
    expect(show(true, true)).toContain('End event')
    expect(show(false, true)).not.toContain('End event')
    for (const label of ['Schedule event', 'Edit event', 'Cancel event', 'Who’s interested']) {
      expect(member).not.toContain(label)
      expect(moderator).toContain(label)
    }
  } finally {
    source.initial = initial
  }
})

test('an early start takes the room header while other schedules keep their order', async () => {
  const place = setup('ann')
  const scheduled = hostedStage(item())
  const live = hostedStage(item({ id: 8, status: 'live', starts_at: 5500 }))
  const list = { events: [scheduled, live], manageable: [] }
  expect(featuredEvent(list, 100, '1')).toBe(live)
  expect(featuredEvent(list, 100, '2')).toBeUndefined()
  expect(list.events[0]).toBe(scheduled)
  expect(hostedStage(item({ status: 'ended' })).status).toBe('ended')
  let notify: string | null | undefined
  answerOp(place.account.api, ops.start_event, req => {
    notify = req.body?.notify
    return item({ status: 'live' })
  })
  await changeEvent(place, scheduled, 'start', 'none')
  expect(notify).toBe('none')
})

test('a hosted alert waits for admission, uncovers the room, and never joins a call', async () => {
  const { account } = setup('bob')
  const { store } = account
  account.identities.setAccount('bob')
  const peer = account.identities.get()!
  peer.useP2p.setState({ account: 'bob', home: true, enabled: true })
  const pending = Promise.withResolvers<void>()
  const alerts: AlertInput[] = []
  let visits = 0
  let joins = 0
  store.setState({
    alertFrom: a => alerts.push(a),
    openChannel: async (server, channelId, _nav, _at, _intent, current) => {
      ++visits
      await pending.promise
      if (current?.()) store.setState({ view: { kind: 'channel', server, channelId } })
    },
    joinVoice: async () => {
      ++joins
    },
  })
  store.getState().applyWsEvent({
    type: 'inbox',
    username: 'bob',
    server: 'club',
    channel_id: 1,
    id: 1,
    what: 'started',
    title: 'Town hall',
  })
  const result = alerts[0].go(true)
  expect(result instanceof Promise).toBe(true)
  expect(peer.useP2p.getState().home).toBe(true)
  pending.resolve()
  await result
  expect(peer.useP2p.getState().home).toBe(false)
  expect(store.getState().view).toEqual({ kind: 'channel', server: 'club', channelId: 1 })
  expect(joins).toBe(0)
  account.lifetime.endSession()
  await alerts[0].go()
  expect(visits).toBe(1)
})

test('a peer event opens the named identity and requires a separate explicit join', async () => {
  const account = testAccount('bob')
  createPeerFixture(account, 'bob')
  const peer = account.identities.add('work')
  const place = P2pRoom.open(peer, 'club')
  const view = peerServerView('club', 'bob-key', {
    channels: [peerChannelView('a', 'Hall', 'voice')],
  })
  peer.useP2p.setState({
    enabled: true,
    account: 'bob',
    me: 'bob-key',
    servers: { club: view },
  })
  let joins = 0
  peer.p2pVoice.join = async (room, ch) => {
    ++joins
    peer.useP2p.setState({ voice: { room, ch } })
  }
  await openRoom(place, 'a')
  expect(account.identities.viewed()).toBe(peer)
  expect(peer.useP2p.getState().server).toEqual({ room: 'club', ch: 'a' })
  expect(joins).toBe(0)
  expect(await joinEventRoom(place, 'a')).toBe(true)
  expect(joins).toBe(1)
  peer.useP2p.setState({ reader: true })
  await expect(joinEventRoom(place, 'a')).rejects.toThrow('unavailable')
  expect(joins).toBe(1)
})

test('a deleted peer room vanishes from the schedule before a slow refresh can finish', async () => {
  const app = createPeerFixture(testAccount('sam'), 'sam')
  const channel = peerChannelView('1', 'Hall', 'voice')
  const club = peerServerView('club', 'key', { channels: [channel] })
  app.useP2p.setState({ account: 'sam', me: 'key', enabled: true, servers: { club } })
  const place = P2pRoom.open(app, 'club')
  const stale = { events: [hostedStage(item())], manageable: ['1'] }
  const late = Promise.withResolvers<EventList>()
  app.scheduledStages.list = async () => stale
  const source = roomEvents(place).state
  const off = source.subscribe(() => {})
  try {
    await drain()
    expect(source.get().events).toHaveLength(1)
    app.scheduledStages.list = () => late.promise
    const gone = { ...club, channels: [{ ...channel, gone: true as const }], seq: club.seq + 1 }
    app.useP2p.setState({ servers: { club: gone } })
    expect(source.get().events).toEqual([])
    expect(source.get().manageable).toEqual([])
    await expect(joinEventRoom(place, '1')).rejects.toThrow('unavailable')
    expect(() => app.scheduledStages.interest('club', '1', '7', true)).toThrow('unavailable')
    late.resolve(stale)
    await drain()
    expect(source.get().events).toEqual([])
  } finally {
    late.resolve(stale)
    off()
  }
})

test('stage arrival stops live publishing and promotion leaves the microphone off', () => {
  const { account } = setup('bob')
  const { store, rtc } = account
  const changes: string[] = []
  const event = (speakers: string[], live = true) =>
    store.getState().applyWsEvent({
      type: 'voice_stage',
      server: 'club',
      channel_id: 1,
      stage: {
        live,
        mode: 'stage',
        speakers,
        hands: [],
        muted: [],
        spotlight: [],
        topic: 'Town hall',
        event_id: live ? 7 : null,
      },
    })
  store.setState({ voice: { server: 'club', channelId: 1 } })
  Object.assign(rtc, {
    active: () => true,
    setMediaChoices: () => {},
    setMuted: (on: boolean) => {
      changes.push('mic ' + on)
      rtc.muted = on
    },
    share: async (on: boolean) => {
      changes.push('share ' + on)
    },
    camera: async (on: boolean) => {
      changes.push('camera ' + on)
    },
  })
  event(['alice'])
  expect(store.getState().selfAudio.muted).toBe(true)
  expect(changes).toContain('mic true')
  expect(changes).toContain('share false')
  expect(changes).toContain('camera false')
  event(['alice', 'bob'])
  expect(changes).not.toContain('mic false')
  store.getState().toggleMute()
  expect(changes).toContain('mic false')
  event(['alice'])
  event([], false)
  expect(store.getState().selfAudio.muted).toBe(true)
  store
    .getState()
    .applyWsEvent({ type: 'voice_state', channel_id: 1, server: 'club', users: [], audio: null })
  expect(store.getState().voiceStage[1]).toBeUndefined()
})

test('only a seated moderator of this live event can act on raised hands', () => {
  const place = setup('bob')
  const { account } = place
  const event = hostedStage(item({ status: 'live' }))
  account.store.setState({
    voice: { server: 'club', channelId: 1 },
    voiceStage: {
      1: {
        event_id: 7,
        live: true,
        mode: 'stage',
        topic: 'Town hall',
        speakers: ['bob'],
        muted: [],
        hands: ['alice'],
        spotlight: [],
      },
    },
  })
  const show = (canManage: boolean, id = event.id) =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <EventStage place={place} event={{ ...event, id, canManage }} />
        <EventStage place={place} event={{ ...event, id, canManage }} details />
      </AccountProvider>
    )
  expect(show(true)).toContain('Step down')
  expect(show(true)).toContain('Move to stage')
  expect(show(true)).toContain('alice')
  expect(show(false)).not.toContain('alice')
  expect(show(false)).not.toContain('Move to stage')
  expect(show(true, '8')).toBe('')
  account.store.setState({ voice: null })
  expect(show(true)).toBe('')
})

test('a stale event control cannot close a replacement stage in the same room', async () => {
  const place = setup('bob')
  place.account.store.setState({
    voiceStage: {
      1: {
        event_id: 8,
        live: true,
        mode: 'stage',
        topic: 'Later event',
        speakers: ['bob'],
        muted: [],
        hands: [],
        spotlight: [],
      },
    },
  })
  const stale = hostedStage(item({ status: 'live' }))
  await expect(changeEvent(place, stale, 'end')).rejects.toThrow('different stage')
})

test('a paged membership is checked before delivering the hosted alert', async () => {
  const { account } = setup('bob')
  const { store } = account
  const membership = Promise.withResolvers<void>()
  const alerts: AlertInput[] = []
  store.setState({
    me: me('bob', { servers: [] }),
    serversMore: true,
    alertFrom: a => alerts.push(a),
    ensureServers: async () => {
      await membership.promise
      store.setState({ me: me('bob', { servers: [summary('club')] }) })
    },
  })
  for (const server of ['club', 'other'])
    store.getState().applyWsEvent({
      type: 'inbox',
      username: 'bob',
      server,
      channel_id: 1,
      id: 1,
      what: 'started',
      title: 'Town hall',
    })
  expect(alerts).toHaveLength(0)
  membership.resolve()
  await drain()
  expect(alerts.map(a => a.server)).toEqual(['club'])
  expect(alerts[0].name).toBe('Stage started')
})

test('Home shares each peer schedule independently and coalesces a busy room’s updates', async () => {
  const app = createPeerFixture(testAccount('sam'), 'sam')
  const view = (room: string) =>
    peerServerView(room, 'key', { channels: [peerChannelView('1', 'Hall', 'voice')] })
  app.useP2p.setState({
    me: 'key',
    account: 'sam',
    enabled: true,
    servers: { slow: view('slow'), fast: view('fast') },
  })
  const slow = Promise.withResolvers<EventList>()
  const page = (title: string): EventList => ({
    events: [hostedStage(item({ title }))],
    manageable: [],
  })
  const scans: string[] = []
  app.scheduledStages.list = async room => {
    scans.push(room)
    return room === 'slow' ? slow.promise : page('Fast')
  }
  const fast = P2pRoom.open(app, 'fast')
  const home = peerSchedules([P2pRoom.open(app, 'slow'), fast])
  const off = home.subscribe(() => {})
  const close = roomEvents(fast).state.subscribe(() => {})
  try {
    await drain()
    expect(home.get().map(e => e.event.title)).toEqual(['Fast'])
    expect(home.get()).toBe(home.get())
    for (let seq = 1; seq < 30; seq++)
      app.useP2p.setState(s => ({
        servers: { ...s.servers, slow: { ...s.servers.slow, seq } },
      }))
    expect(scans).toEqual(['slow', 'fast'])
    slow.resolve(page('Slow'))
    await drain()
    expect(scans).toEqual(['slow', 'fast', 'slow'])
    expect(home.get().map(e => e.event.title)).toEqual(['Slow', 'Fast'])
  } finally {
    close()
    off()
  }
})

test('removing the final event viewer stops paging after an in-flight response', async () => {
  const place = setup('sam')
  const response = Promise.withResolvers<RoomEventPage>()
  let requests = 0
  answerOp(place.account.api, ops.server_events, () => {
    ++requests
    return response.promise
  })
  const off = roomEvents(place).state.subscribe(() => {})
  await drain()
  off()
  response.resolve({ ...page(item()), next: 'later' })
  await drain()
  expect(requests).toBe(1)
  expect(roomEvents(place).state.get().events).toEqual([])
})
