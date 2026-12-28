// Run with bun scripts/identity/scheduled_events.ts against a local RCHAT_SERVER.
// --setup-only exercises the disposable site and its permissions without calling event routes.
import assert from 'node:assert/strict'
import type {
  ApiErrorBody,
  Channel,
  CreatedServer,
  NewRoomEvent,
  RoomEvent,
  RoomEventPage,
  RoomEventPeople,
  RoomStatus,
  ServerDetail,
} from '../../apps/web/app/lib/api/gen'
import { withSite, type Site } from './instance'

async function setup({ api, register }: Site) {
  const owner = await register('organizer')
  const reader = await register('reader')
  const visitor = await register('visitor')
  const server = await api<CreatedServer>('/servers', 'POST', owner, {
    name: 'calendar',
    channels: 'text_voice',
    public_read: true,
  })
  const path = '/servers/' + server.name
  const text = server.channels.find(c => c.kind === 'text')
  const voice = server.channels.find(c => c.kind === 'voice')
  assert(text && voice)
  const restricted = await api<Channel>(path + '/channels', 'POST', owner, {
    name: 'book-club',
    kind: 'text',
    restrict_view: true,
  })
  assert(restricted.restrict_view)
  const visible = (detail: ServerDetail, allowed: boolean) => {
    const ids = detail.channels.map(c => c.id)
    assert(ids.includes(text.id) && ids.includes(voice.id))
    assert.equal(ids.includes(restricted.id), allowed)
  }
  for (const member of [reader, visitor]) {
    visible(await api<ServerDetail>(path + '/join', 'POST', member, {}), false)
  }
  const perms = '/channels/' + restricted.id + '/perms'
  await api(perms, 'PUT', owner, {
    subject: 'u:reader',
    can_view: true,
    can_send: true,
    can_read_history: true,
  })
  visible(await api<ServerDetail>(path, 'GET', reader), true)
  visible(await api<ServerDetail>(path, 'GET', visitor), false)
  const revoke = async () => {
    await api(perms + '/u:reader', 'DELETE', owner)
    visible(await api<ServerDetail>(path, 'GET', reader), false)
  }
  return {
    owner,
    reader,
    visitor,
    path,
    text: text.id,
    voice: voice.id,
    restricted: restricted.id,
    revoke,
  }
}

const channelEvents = (id: number) => '/channels/' + id + '/events'
const eventPath = (event: RoomEvent) => '/events/' + event.id

async function events({ api }: Site, fixture: Awaited<ReturnType<typeof setup>>) {
  const { owner, reader, visitor, path, text, voice, restricted, revoke } = fixture
  const schedule = (who: string, channel?: number) =>
    api<RoomEventPage>(
      channel === undefined ? path + '/events' : channelEvents(channel),
      'GET',
      who
    )
  const home = (who: string) => api<RoomEvent[]>('/me/events', 'GET', who)
  const checkSchedule = async (who: string, expected: RoomEvent[]) => {
    const page = await schedule(who)
    assert.equal(page.next, null)
    assert.deepEqual(
      page.events,
      expected.map(e => ({ ...e, can_manage: who === owner }))
    )
    assert.deepEqual(
      await home(who),
      expected.map(e => ({ ...e, can_manage: false }))
    )
  }
  const create = async (channel: number, input: NewRoomEvent) => {
    const event = await api<RoomEvent>(channelEvents(channel), 'POST', owner, input)
    assert.equal(event.channel_id, channel)
    assert.equal(event.created_by, 'organizer')
    assert.equal(event.kind, input.kind ?? 'stage')
    assert.equal(event.location, input.location)
    assert.equal(event.title, input.title)
    assert.equal(event.description, input.description)
    assert.equal(event.starts_at, input.starts_at)
    assert.equal(event.ends_at, input.ends_at ?? null)
    assert.equal(event.status, 'scheduled')
    assert.equal(event.started_at, null)
    assert(event.can_manage)
    assert.equal(event.mine, false)
    assert.equal(event.interested, 0)
    return event
  }
  const now = Math.floor(Date.now() / 1000)
  const details = (title: string, hours: number) => {
    const starts_at = now + hours * 3600
    return { title, description: title + ' details', starts_at, ends_at: starts_at + 1800 }
  }
  const discussion = { ...details('Discussion', 2), kind: 'channel' } as const
  const call = { ...details('Voice chat', 3), kind: 'voice' } as const
  const meetup = { ...details('Reading group', 4), kind: 'external', location: 'Library' } as const
  const day = 86400
  const repeat = [meetup.starts_at + day, meetup.starts_at + 3 * day]

  // Members can see the schedule, but only the owner can manage it here.
  assert.deepEqual(new Set((await schedule(owner)).manageable), new Set([text, voice, restricted]))
  assert.deepEqual((await schedule(reader)).manageable, [])
  await api(channelEvents(text), 'POST', reader, discussion, 403)
  await api(channelEvents(voice), 'POST', reader, call, 403)
  await api(channelEvents(text), 'POST', owner, call, 400)
  await api(channelEvents(voice), 'POST', owner, discussion, 400)
  await api(channelEvents(voice), 'POST', owner, meetup, 400)
  const invalid = async (field: string, input: NewRoomEvent) => {
    const error = await api<ApiErrorBody>(channelEvents(text), 'POST', owner, input, 400)
    assert.equal(error.reason?.field, field)
  }
  await invalid('kind', details('Stage in text', 1))
  await invalid('starts_at', { ...discussion, starts_at: now + 60 })
  await invalid('ends_at', { ...discussion, ends_at: null })
  await invalid('ends_at', { ...discussion, ends_at: discussion.starts_at })
  await invalid('location', { ...discussion, location: 'Library' })
  await invalid('location', { ...meetup, location: ' ' })
  await invalid('repeat_starts', { ...meetup, repeat_starts: [repeat[0], repeat[0]] })
  await invalid('repeat_starts', { ...meetup, repeat_starts: [repeat[0], now + 366 * day] })
  await invalid('repeat_starts', {
    ...meetup,
    repeat_starts: Array.from({ length: 12 }, (_, i) => repeat[0] + i * day),
  })
  await checkSchedule(owner, [])

  // Deliberately create out of order. A legacy request has neither a kind nor a planned end.
  const voiceChat = await create(voice, call)
  const stage = await create(voice, {
    title: 'Talk',
    description: 'Questions',
    starts_at: now + 3600,
  })
  const chat = await create(text, discussion)
  const shared = [stage, chat, voiceChat]
  await checkSchedule(reader, shared)
  assert.deepEqual((await schedule(owner, voice)).events, [stage, voiceChat])
  assert.deepEqual((await schedule(owner, text)).events, [chat])
  await api('/channels/' + voice + '/stage', 'PUT', owner, { event_id: stage.id }, 409)
  await api(eventPath(stage), 'PATCH', owner, { status: 'live' }, 409)
  await api(eventPath(chat), 'PATCH', reader, { title: 'Renamed' }, 403)
  await api(eventPath(chat), 'PATCH', reader, { status: 'live' }, 403)
  await api(eventPath(chat), 'DELETE', reader, undefined, 403)
  await api(eventPath(chat), 'PATCH', owner, { ends_at: null }, 400)
  await api(eventPath(chat), 'PATCH', owner, { status: 'live', title: 'Renamed' }, 400)
  await api(eventPath(chat), 'PATCH', owner, { status: 'ended' }, 409)

  // Three places remain at the server cap. A four-date request must leave all three free.
  const batch = { ...meetup, repeat_starts: repeat }
  await api(
    channelEvents(restricted),
    'POST',
    owner,
    {
      ...meetup,
      repeat_starts: [...repeat, meetup.starts_at + 4 * day],
    },
    409
  )
  await checkSchedule(owner, shared)
  const first = await create(restricted, batch)
  const dates = (await schedule(owner, restricted)).events
  assert.equal(dates.length, 3)
  assert.equal(new Set(dates.map(e => e.id)).size, 3)
  assert.deepEqual(dates[0], first)
  const [, second, third] = dates
  for (const [i, starts_at] of repeat.entries()) {
    assert.deepEqual(dates[i + 1], {
      ...first,
      id: dates[i + 1].id,
      starts_at,
      ends_at: starts_at + 1800,
    })
  }
  const extra = { ...discussion, ...details('Follow-up', 6) }
  await api(channelEvents(restricted), 'POST', owner, extra, 409)
  await checkSchedule(reader, [...shared, ...dates])
  await checkSchedule(visitor, shared)

  const entry = eventPath(second)
  const interest = entry + '/interest'
  const people = async () =>
    (await api<RoomEventPeople>(entry + '/interested', 'GET', owner)).users.map(u => u.username)
  for (const mine of [true, true, false, false, true]) {
    assert.deepEqual(await api(interest, mine ? 'PUT' : 'DELETE', reader), {
      interested: mine ? 1 : 0,
      mine,
    })
  }
  await api(interest, 'PUT', owner, undefined, 409)
  await api(entry + '/interested', 'GET', reader, undefined, 403)
  assert.deepEqual(await people(), ['reader'])
  await checkSchedule(reader, [...shared, first, { ...second, interested: 1, mine: true }, third])

  // Only this occurrence moves. Its RSVP survives and the last date can be cancelled separately.
  const change = { ...details('Reading group moved', 30), location: 'Garden' }
  const moved = await api<RoomEvent>(entry, 'PATCH', owner, change)
  assert.deepEqual(moved, { ...second, ...change, interested: 1 })
  await api(eventPath(third), 'DELETE', owner)
  await api(eventPath(third) + '/interest', 'PUT', reader, undefined, 409)
  assert.deepEqual((await schedule(owner, restricted)).events, [first, moved])
  const followUp = await create(restricted, extra)
  await checkSchedule(reader, [...shared, first, followUp, { ...moved, mine: true }])

  const hidden = async (who: string) => {
    await api(channelEvents(restricted), 'GET', who, undefined, 404)
    await api(channelEvents(restricted), 'POST', who, meetup, 404)
    await api(entry, 'PATCH', who, { status: 'live' }, 404)
    await api(entry, 'DELETE', who, undefined, 404)
    await api(interest, 'PUT', who, undefined, 404)
    await api(interest, 'DELETE', who, undefined, 404)
    await api(entry + '/interested', 'GET', who, undefined, 404)
  }
  await hidden(visitor)
  await revoke()
  await hidden(reader)
  await checkSchedule(reader, shared)
  assert.deepEqual(await people(), [])
  await api(entry, 'DELETE', owner)
  await api(eventPath(followUp), 'DELETE', owner)

  // Public reading alone does not entitle a former member to see or join events.
  await api(path + '/leave', 'POST', visitor)
  await api(path + '/events', 'GET', visitor, undefined, 404)
  await api(channelEvents(text), 'GET', visitor, undefined, 404)
  await api(eventPath(chat) + '/interest', 'PUT', visitor, undefined, 404)
  assert.deepEqual(await home(visitor), [])

  for (const event of [first, chat, voiceChat]) {
    const url = eventPath(event)
    const live = await api<RoomEvent>(url, 'PATCH', owner, { status: 'live' })
    assert(live.started_at && live.started_at >= now && live.started_at < event.starts_at)
    assert.deepEqual(live, { ...event, status: 'live', started_at: live.started_at })
    assert((await home(owner)).some(e => e.id === event.id && e.status === 'live'))
    if (event === first) {
      await checkSchedule(reader, shared)
    } else {
      assert((await home(reader)).some(e => e.id === event.id && e.status === 'live'))
      await api(url, 'PATCH', reader, { status: 'ended' }, 403)
    }
    if (event === voiceChat) {
      const room = await api<RoomStatus>('/channels/' + voice + '/room', 'GET', owner)
      assert.equal(room.live, false)
      assert.equal(room.event_id, null)
    }
    await api(url + '/interest', 'PUT', owner, undefined, 409)
    await api(url, 'DELETE', owner, undefined, 409)
    const ended = await api<RoomEvent>(url, 'PATCH', owner, { status: 'ended' })
    assert.deepEqual(ended, { ...live, status: 'ended' })
    await api(url, 'PATCH', owner, { status: 'live' }, 409)
    assert(!(await schedule(owner, event.channel_id)).events.some(e => e.id === event.id))
    assert(!(await home(owner)).some(e => e.id === event.id))
  }
  await checkSchedule(reader, [stage])
  await api(eventPath(stage), 'DELETE', owner)
  await checkSchedule(owner, [])
  console.log(
    'Verified scheduled event kinds, repeat dates, limits, RSVPs, visibility and lifecycle.'
  )
}

await withSite(
  async site => {
    const fixture = await setup(site)
    if (process.argv.includes('--setup-only')) {
      await fixture.revoke()
      console.log('Verified three local accounts, server membership and restricted channel access.')
      return
    }
    await events(site, fixture)
  },
  {
    env: {
      APP_MODE: 'api-only',
      FEATURE_ROOM_EVENTS: 'on',
      ROOM_EVENTS_MAX: '6',
      ROOM_EVENT_INTEREST_MAX: '1',
      RATE_LIMIT_BURST: '300',
      RUST_LOG: 'off',
    },
  }
)
