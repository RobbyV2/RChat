import { expect, test } from 'bun:test'
import { ops, type RoomEvent, type RoomEventPage } from '../api/gen'
import { roomSchedule } from '../offline/room_events'
import { pingWords } from '../ping_words'
import { HostedServer } from '../place/place'
import {
  changeEvent,
  eventRoomKind,
  hostedStage,
  joinEventRoom,
  openRoom,
  roomEvents,
  roomName,
  saveEvent,
  upcoming,
  visibleRoom,
} from '../place/room_events'
import {
  openEventFragment,
  openHostedEventRoom,
  restoreEventFragment,
} from '../room_event_navigation'
import type { EventKind } from '../room_events'
import { scheduleFor } from '../server_browser/events'
import { ChannelPermBit } from '../types'
import { drain, me, serverDetail, summary, textChannel } from './fixtures'
import { answerOp } from './helpers/api_stub'
import { testAccount } from './test_account'

const start = 2_000_000_000
function event(kind: EventKind, channel_id = 1): RoomEvent {
  return {
    id: 7,
    kind,
    server: 'club',
    channel_id,
    ...(kind === 'external' ? { location: 'Garden hall' } : {}),
    title: 'Book exchange',
    description: 'Bring a book',
    starts_at: start,
    ends_at: start + 3600,
    created_at: 1,
    created_by: 'manager',
    started_at: null,
    interested: 2,
    mine: false,
    status: 'scheduled',
    can_manage: true,
  }
}

function setup() {
  const account = testAccount('member')
  const text = { ...textChannel(1), my_perms: ChannelPermBit.ViewChannels }
  const club = serverDetail('club', {
    channels: [
      text,
      { ...textChannel(2), kind: 'voice' },
      { ...text, id: 3, kind: 'forum' },
      { ...text, id: 4, sensitive: true },
      { ...text, id: 5, restrict_view: true },
      { ...text, id: 6, my_perms: 0n },
    ],
  })
  account.store.setState(s => ({
    me: me('member', { servers: [summary('club')] }),
    guest: false,
    settings: { ...s.settings, room_events: true },
    servers: { club },
    view: { kind: 'channel', server: 'club', channelId: 1 },
  }))
  return HostedServer.open(account, 'club')
}

test('an event must match a currently visible, joined destination without a staff override', () => {
  const place = setup()
  const store = place.account.store
  const initial = store.getState()
  expect(eventRoomKind(place, '1')).toBe('text')
  expect(eventRoomKind(place, '2')).toBe('voice')
  expect(visibleRoom(place, '1', 'external')).toBe(true)
  expect(visibleRoom(place, '2', 'voice')).toBe(true)
  expect(visibleRoom(place, '1', 'stage')).toBe(false)
  expect(visibleRoom(place, '2', 'channel')).toBe(false)
  expect(visibleRoom(place, '5', 'channel')).toBe(true)
  for (const id of ['3', '4', '6', '0', '01', '7']) expect(visibleRoom(place, id)).toBe(false)
  for (const patch of [
    { guest: true },
    { authExpired: true },
    { signedOut: true },
    { policyPending: true },
    { streamer: true },
    { me: me('member') },
    { me: { ...initial.me!, is_site_admin: true } },
    { channelLabelEpoch: 1 },
    { staffOpen: [5] },
    { staffAsk: 5 },
    { staffShut: { kind: 'channel' as const, server: 'club', channelId: 5 } },
    {
      servers: { club: { ...initial.servers.club, gate: { state: 'held' as const, missing: [] } } },
    },
  ]) {
    store.setState({ ...initial, ...patch })
    expect(visibleRoom(place, '5')).toBe(false)
    expect(roomName(place, '5')).toBeUndefined()
  }
})

test('a pending list cannot restore a channel after a staff override', async () => {
  const place = setup()
  const { api, store } = place.account
  const page: RoomEventPage = {
    timed: true,
    events: [
      event('channel'),
      { ...event('voice', 2), id: 8 },
      { ...event('stage', 1), id: 9 },
      { ...event('external', 4), id: 10 },
    ],
    manageable: [1, 2, 3, 4, 6],
    next: null,
  }
  answerOp(api, ops.server_events, () => page)
  const source = roomEvents(place).state
  const stop = source.subscribe(() => {})
  const later = Promise.withResolvers<RoomEventPage>()
  try {
    await drain()
    expect(source.get().events.map(e => e.id)).toEqual(['7', '8'])
    expect(source.get().manageable).toEqual(['1', '2'])
    expect(source.get().ready).toBe(true)
    answerOp(api, ops.server_events, () => later.promise)
    store.setState({ staffOpen: [1] })
    expect(source.get().events).toEqual([])
    expect(source.get().manageable).toEqual([])
    later.resolve(page)
    await drain()
    expect(source.get().events.map(e => e.id)).toEqual(['8'])
    expect(source.get().manageable).toEqual(['2'])
    store.setState({ signedOut: true })
    expect(source.get().events).toEqual([])
  } finally {
    later.resolve(page)
    stop()
  }
})

test('losing management while a card is open prevents stale edits and starts', async () => {
  const place = setup()
  const { api } = place.account
  const card = event('channel')
  let sent = 0
  answerOp(api, ops.edit_event, () => {
    sent++
    return card
  })
  answerOp(api, ops.server_events, () => ({
    timed: true,
    events: [card],
    manageable: [1],
    next: null,
  }))
  const source = roomEvents(place)
  const stop = source.state.subscribe(() => {})
  try {
    await drain()
    const prior = source.state.get().events[0]
    expect(prior.canManage).toBe(true)
    answerOp(api, ops.server_events, () => ({
      timed: true,
      events: [card],
      manageable: [],
      next: null,
    }))
    await source.refresh()
    expect(source.state.get().events[0].canManage).toBe(false)
    await expect(changeEvent(place, prior, 'start')).rejects.toThrow('changed')
    await expect(saveEvent(place, prior.channel, prior, prior.id)).rejects.toThrow('changed')
    expect(sent).toBe(0)
  } finally {
    stop()
  }
})

test('a live text alert uses neutral wording and hides inaccessible channel details', () => {
  const { store } = setup().account
  const notices: unknown[] = []
  store.setState({ alertFrom: item => notices.push([item.name, item.channel, item.body]) })
  for (const channel_id of [1, 4, 6])
    store.getState().applyWsEvent({
      type: 'inbox',
      username: 'member',
      id: channel_id,
      channel_id,
      server: 'club',
      what: 'live',
      title: 'Garden picnic',
    })
  expect(notices).toEqual([
    ['Live now', 'c1', 'Garden picnic'],
    ['Live now', null, ''],
    ['Live now', null, ''],
  ])
  expect(pingWords('event_started')).not.toContain('stage')
})

test('new targets carry their kind, location and additional dates only on creation', async () => {
  const place = setup()
  const { api } = place.account
  const creates: unknown[] = []
  const edits: unknown[] = []
  answerOp(api, ops.channel_events, req => ({
    timed: true,
    events: req.path.id === 1 ? [event('external')] : [],
    manageable: [req.path.id],
    next: null,
  }))
  answerOp(api, ops.create_event, req => {
    creates.push([req.path.id, req.body])
    return event('external')
  })
  answerOp(api, ops.edit_event, req => {
    edits.push([req.path.id, req.body])
    return event('external')
  })
  const fields = { title: 'Lunch', description: '', starts_at: start, ends_at: start + 3600 }
  const details = {
    ...fields,
    kind: 'external' as const,
    location: 'Park',
    repeat_starts: [start + 86400],
  }
  await saveEvent(place, '1', details)
  await saveEvent(place, '1', details, '7')
  await saveEvent(place, '2', { ...fields, kind: 'voice' })
  await expect(saveEvent(place, '2', details)).rejects.toThrow('unavailable')
  expect(creates).toEqual([
    [1, details],
    [2, { ...fields, kind: 'voice' }],
  ])
  expect(edits).toEqual([[7, { ...fields, location: 'Park' }]])
})

test('manual non-stage transitions only update event status, and timers leave stage rules alone', async () => {
  const place = setup()
  const { api } = place.account
  const calls: unknown[] = []
  answerOp(api, ops.edit_event, req => {
    calls.push([req.path.id, req.body])
    return event('channel')
  })
  for (const kind of ['channel', 'voice', 'external'] as const) {
    const entry = hostedStage(event(kind, kind === 'voice' ? 2 : 1))
    answerOp(api, ops.channel_events, req => ({
      timed: true,
      events: [event(kind, req.path.id)],
      manageable: [req.path.id],
      next: null,
    }))
    const page = { events: [entry], manageable: [entry.channel] }
    expect(upcoming(page, start - 1)[0].status).toBe('scheduled')
    expect(upcoming(page, start)[0].status).toBe('live')
    expect(upcoming(page, start + 3600)).toEqual([])
    await changeEvent(place, entry, 'start')
    await changeEvent(place, { ...entry, status: 'live' }, 'end')
    await expect(changeEvent(place, { ...entry, canManage: false }, 'start')).rejects.toThrow()
  }
  expect(calls).toEqual(
    Array(3)
      .fill([
        [7, { status: 'live' }],
        [7, { status: 'ended' }],
      ])
      .flat()
  )
  expect(place.account.store.getState().voice).toBeNull()
})

test('an old or mixed schedule never turns a timed event or a series into one stage', async () => {
  const place = setup()
  const { api } = place.account
  const fields = { title: 'Reading', description: '', starts_at: start, ends_at: start + 3600 }
  const series = { ...fields, kind: 'stage' as const, repeat_starts: [start + 86400] }
  const writes: unknown[] = []
  answerOp(api, ops.create_event, req => {
    writes.push(req.body)
    return event('stage', 2)
  })
  const legacy = { events: [], manageable: [1, 2], next: null }
  let probes = 0
  answerOp(api, ops.channel_events, () => {
    probes++
    return legacy
  })
  await expect(saveEvent(place, '2', { ...fields, kind: 'voice' })).rejects.toThrow(
    'individual stage'
  )
  await expect(saveEvent(place, '2', series)).rejects.toThrow('individual stage')
  expect(probes).toBe(2)
  expect(writes).toEqual([])

  answerOp(api, ops.server_events, req =>
    req.query?.cursor
      ? legacy
      : {
          timed: true,
          events: [event('channel')],
          manageable: [1, 2],
          next: 'next',
        }
  )
  const source = roomEvents(place)
  const stop = source.state.subscribe(() => {})
  try {
    await drain()
    const mixed = source.state.get()
    expect(mixed.timed).toBe(false)
    expect(mixed.manageable).toEqual(['2'])
    expect(mixed.events[0].canManage).toBe(false)
    await expect(saveEvent(place, '1', { ...fields, kind: 'channel' })).rejects.toThrow(
      'individual stage'
    )
    await expect(saveEvent(place, '2', series)).rejects.toThrow('individual stage')
    expect(writes).toEqual([])
    await saveEvent(place, '2', { ...fields, kind: 'stage' })
    expect(writes).toEqual([fields])
    answerOp(api, ops.server_events, () => ({ ...legacy, timed: true }))
    await source.refresh()
    expect(source.state.get().timed).toBe(true)
    await saveEvent(place, '2', series)
    expect(writes).toEqual([fields, { ...fields, repeat_starts: series.repeat_starts }])
    expect(probes).toBe(2)
  } finally {
    stop()
  }
})

test('a delayed capability check cannot send a creation after a session change', async () => {
  const place = setup()
  const reply = Promise.withResolvers<RoomEventPage>()
  let sent = false
  answerOp(place.account.api, ops.channel_events, () => reply.promise)
  answerOp(place.account.api, ops.create_event, () => {
    sent = true
    return event('voice', 2)
  })
  const pending = saveEvent(place, '2', hostedStage(event('voice', 2)))
  place.account.lifetime.endSession()
  reply.resolve({ timed: true, events: [], manageable: [2], next: null })
  await expect(pending).rejects.toThrow()
  expect(sent).toBe(false)
})

test('event links require the exact active channel and navigation never joins audio', async () => {
  const place = setup()
  const { account } = place
  const { store } = account
  const visits: number[] = []
  let joined = false
  store.setState({
    openChannel: async (_, id) => {
      visits.push(id)
    },
    joinVoice: async () => {
      joined = true
    },
  })
  for (const [channel, hash] of [
    [2, '#event=7'],
    [1, '#event=00'],
    [1, '#event=2&x=1'],
  ] as const)
    openEventFragment(account, 'club', channel, hash)
  expect(store.getState().activeDialog).toBeNull()
  openEventFragment(account, 'club', 1, '#event=7')
  expect(store.getState().activeDialog).toMatchObject({
    kind: 'room_events',
    channel: '1',
    eventId: '7',
  })
  store.getState().closeDialog()
  await openRoom(place, '1')
  await openHostedEventRoom(account, 'club', 2)
  await expect(joinEventRoom(place, '1')).rejects.toThrow('unavailable')
  store.setState({ staffOpen: [1] })
  openEventFragment(account, 'club', 1, '#event=7')
  await openHostedEventRoom(account, 'club', 1)
  expect(store.getState().activeDialog).toBeNull()
  expect(visits).toEqual([1, 2])
  expect(joined).toBe(false)
})

test('a text-only server preview shares the title without exporting a restricted event or location', async () => {
  const place = setup()
  const { store, api } = place.account
  store.setState(s => ({
    servers: {
      club: { ...s.servers.club, channels: s.servers.club.channels.filter(c => c.kind === 'text') },
    },
  }))
  answerOp(api, ops.server_events, () => ({
    events: [
      event('external'),
      { ...event('channel', 5), starts_at: start - 1, id: 9, title: 'Hidden' },
    ],
    manageable: [],
    next: null,
  }))
  const preview = scheduleFor(place)()!
  const off = preview.subscribe(() => {})
  try {
    await drain()
    expect(preview.get()).toEqual({ title: 'Book exchange', startsAt: start, channel: '1' })
  } finally {
    off()
  }
})

test('offline schedules retain event metadata but discard attendee and management fields', () => {
  const parse = (e: unknown) => roomSchedule.parse({ server: 'club', channel_id: 1, events: [e] })
  const saved = parse(event('external'))
  expect(saved.ok).toBe(true)
  if (!saved.ok) return
  const row = saved.value.events[0]
  expect(row.kind).toBe('external')
  expect(row.location).toBe('Garden hall')
  for (const field of ['mine', 'created_by', 'can_manage', 'interested'])
    expect(row).not.toHaveProperty(field)
  expect(parse({ ...event('external'), location: null }).ok).toBe(false)
  expect(parse({ ...event('channel'), location: 'Private' }).ok).toBe(false)
  expect(parse({ ...event('voice', 2), ends_at: null }).ok).toBe(false)
})

test('a voice event waits for both settings and policy and opens only for the same navigation', () => {
  for (const cancel of ['none', 'navigate', 'leave', 'sign out', 'withdraw', 'switch'] as const) {
    const { account } = setup()
    const { store } = account
    store.setState({
      settingsLoaded: false,
      policyPending: true,
      view: { kind: 'channel', server: 'club', channelId: 2 },
    })
    let current = true
    restoreEventFragment(account, 'club', 2, '#event=42', () => current)
    expect(store.getState().activeDialog).toBeNull()
    store.setState({ settingsLoaded: true })
    expect(store.getState().activeDialog).toBeNull()
    if (cancel === 'navigate') store.setState({ view: null })
    if (cancel === 'leave') store.setState({ me: me('member', { servers: [] }) })
    if (cancel === 'sign out') account.lifetime.endSession()
    if (cancel === 'withdraw')
      store.setState(s => ({ settings: { ...s.settings, room_events: false } }))
    if (cancel === 'switch') current = false
    store.setState({ policyPending: false })
    if (cancel === 'none') {
      expect(store.getState().activeDialog).toMatchObject({
        kind: 'room_events',
        channel: '2',
        eventId: '42',
      })
      store.getState().closeDialog()
      store.setState({ policyPending: true })
      store.setState({ policyPending: false })
    }
    expect(store.getState().activeDialog).toBeNull()
  }
})
