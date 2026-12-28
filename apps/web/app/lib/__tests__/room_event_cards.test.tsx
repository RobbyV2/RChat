import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { DownloadedRoomEvents } from '../../components/room/downloaded_room_events'
import {
  EventTime,
  nextEventUpdate,
  RoomEventHeader,
  RoomEventLine,
  UpcomingEventCard,
} from '../../components/room/room_event_card'
import { EventStage } from '../../components/room/room_event_stage'
import { changeSpeaker } from '../../components/room/stage_speakers'
import { AccountProvider } from '../client/react'
import { newDownload } from '../offline/download'
import { HostedServer, P2pRoom } from '../place/place'
import { roomEvents, type EventPlace } from '../place/room_events'
import { EVENT_GRACE, type ScheduledStage } from '../room_events'
import { ChannelPermBit } from '../types'
import { me, serverDetail, summary, textChannel } from './fixtures'
import { peerChannelView, peerServerView } from './helpers/server_view'
import { createPeerFixture } from './peer_fixture'
import { testAccount } from './test_account'

const start = new Date(2036, 6, 15, 14, 30)
const starts_at = start.getTime() / 1000
const event: ScheduledStage = {
  id: '12',
  channel: '1',
  title: 'Book club',
  description: '',
  status: 'scheduled',
  starts_at,
  ends_at: starts_at + 3600,
  canManage: false,
  interested: 3,
  mine: false,
}

function club() {
  const account = testAccount('reader')
  account.store.setState(s => ({
    guest: false,
    settings: { ...s.settings, room_events: true },
    me: me('reader', { servers: [summary('town')] }),
    servers: {
      town: serverDetail('town', {
        channels: [
          { ...textChannel(1), name: 'Hall', kind: 'voice' },
          { ...textChannel(2), name: 'Lobby', my_perms: ChannelPermBit.ViewChannels },
        ],
      }),
    },
  }))
  return HostedServer.open(account, 'town')
}

const card = (place: EventPlace, patch: Partial<ScheduledStage>, now = starts_at - 600) =>
  renderToStaticMarkup(
    <AccountProvider session={place.account}>
      <UpcomingEventCard place={place} event={{ ...event, ...patch }} now={now} />
    </AccountProvider>
  )

test('local calendar dates appear once a day and both event endpoints keep their instants', () => {
  const show = (end: Date) =>
    renderToStaticMarkup(
      <EventTime event={{ ...event, ends_at: end.getTime() / 1000 }} now={starts_at - 60} />
    )
  const today = new Date(2036, 6, 15, 16)
  const tomorrow = new Date(2036, 6, 16, 2)
  const local = (date: Date) =>
    date.toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' })
  const sameDay = show(today)
  expect(sameDay).toContain(start.toISOString())
  expect(sameDay).toContain(today.toISOString())
  expect(sameDay).toContain(local(start))
  expect(sameDay).not.toContain(local(today))
  expect(sameDay).toContain(today.toLocaleTimeString(undefined, { timeStyle: 'short' }))
  expect(show(tomorrow)).toContain(local(tomorrow))
})

test('clock wakes for the next relevant start, timed end or stage expiry', () => {
  const timed: ScheduledStage = { ...event, channel: '2', kind: 'channel', ends_at: starts_at + 10 }
  expect(nextEventUpdate([timed], starts_at - 2)).toBe(starts_at)
  expect(nextEventUpdate([timed], starts_at)).toBe(starts_at + 10)
  expect(nextEventUpdate([timed], starts_at, '1')).toBe(Infinity)
  expect(nextEventUpdate([timed], starts_at + 10)).toBe(Infinity)
  expect(nextEventUpdate([event], starts_at + EVENT_GRACE - 1)).toBe(starts_at + EVENT_GRACE)
  expect(nextEventUpdate([{ ...event, status: 'live' }], starts_at)).toBe(Infinity)
})

test('Home uses the hosting channel and never turns an external location into a link', () => {
  const place = club()
  const location = 'https://example.org/meet?over=<there>'
  const elsewhere = { channel: '2', kind: 'external', location } as const
  const html = card(place, elsewhere)
  for (const label of ['Elsewhere', 'Lobby', '3 interested', 'Notify me', 'Open channel'])
    expect(html).toContain(label)
  expect(html).toContain('https://example.org/meet?over=&lt;there&gt;')
  for (const label of ['href=', 'Join room', 'Open room', '<there>'])
    expect(html).not.toContain(label)
  const text = card(place, { channel: '2', kind: 'channel', location, mine: true })
  expect(text).toContain('Text channel')
  expect(text).toContain('Open channel')
  expect(text).toContain('Stop notifying')
  expect(text).not.toContain('example.org')
  expect(card(place, { ...elsewhere, channel: '1' })).toBe('')
  place.account.store.setState({ staffOpen: [2] })
  expect(card(place, elsewhere)).toBe('')
  place.account.store.setState({ staffOpen: [], streamer: true })
  expect(card(place, elsewhere)).toBe('')
  place.account.store.setState({ streamer: false })
  place.account.store.setState(s => ({ settings: { ...s.settings, room_events: false } }))
  expect(card(place, elsewhere)).toBe('')
})

test('timed events become live and expire without an audio action, legacy stages wait', () => {
  const place = club()
  const calls: string[] = []
  place.account.store.setState({
    joinVoice: async () => {
      calls.push('join')
    },
    stageAction: () => calls.push('stage'),
  })
  for (const kind of ['voice', 'channel', 'external'] as const) {
    const patch = {
      kind,
      channel: kind === 'voice' ? '1' : '2',
      location: kind === 'external' ? 'Library' : null,
    }
    const html = card(place, patch, starts_at)
    expect(html).toContain('Live now')
    expect(html).toContain(kind === 'voice' ? 'Open room' : 'Open channel')
    expect(html).not.toContain('Notify me')
    expect(html).not.toContain('Join room')
    expect(card(place, patch, starts_at + 3600)).toBe('')
    expect(card(place, { ...patch, status: 'live' }, starts_at - 60)).toContain('Live now')
    expect(card(place, { ...patch, status: 'ended' }, starts_at + 1)).toBe('')
    expect(card(place, { ...patch, status: 'cancelled' })).toBe('')
  }
  const legacy = card(place, {}, starts_at + 1)
  expect(legacy).toContain('Stage')
  expect(legacy).toContain('Waiting for a moderator')
  expect(legacy).toContain('Open room')
  expect(calls).toEqual([])
})

test('a live regular voice event cannot acquire controls for a matching stage seat', () => {
  const place = club()
  const { account } = place
  const calls: string[] = []
  account.store.setState({
    voice: { server: 'town', channelId: 1 },
    voiceUsers: { 1: ['reader'] },
    voiceStage: {
      1: {
        live: true,
        mode: 'stage',
        event_id: 12,
        topic: 'Town hall',
        speakers: ['reader'],
        hands: ['guest'],
        muted: [],
        spotlight: [],
      },
    },
    stageAction: () => calls.push('stage'),
  })
  const now = Math.floor(account.time.now() / 1000)
  const voice = {
    ...event,
    kind: 'voice',
    status: 'live',
    canManage: true,
    starts_at: now - 60,
    ends_at: now + 60,
  } as const
  const source = roomEvents(place).state
  const initial = source.initial
  source.initial = () => ({ events: [voice], manageable: ['1'], busy: false })
  try {
    const html = renderToStaticMarkup(
      <AccountProvider session={account}>
        <RoomEventHeader place={place} channel="1" />
        <RoomEventLine place={place} channel="1" />
        <EventStage place={place} event={voice} details />
      </AccountProvider>
    )
    expect(html).toContain('Voice')
    expect(html).toContain('Live now')
    expect(html).toContain('Town hall')
    for (const label of ['Hands (', 'Step down', 'Move to stage', 'You’re on stage'])
      expect(html).not.toContain(label)
    expect(changeSpeaker(place, voice, 'reader', 'move_down')).toBe(false)
    account.store.setState({ streamer: true })
    const stage = { ...voice, kind: 'stage' } as const
    expect(changeSpeaker(place, stage, 'reader', 'move_down')).toBe(false)
    expect(renderToStaticMarkup(<EventStage place={place} event={stage} details />)).toBe('')
    expect(calls).toEqual([])
  } finally {
    source.initial = initial
  }
})

test('peer Home keeps local reminders and drops inaccessible rooms', () => {
  const app = createPeerFixture(testAccount('reader'), 'reader')
  const channel = peerChannelView('1', 'Peer hall', 'voice')
  const room = peerServerView('club', 'key', { channels: [channel] })
  app.useP2p.setState({ enabled: true, account: 'reader', me: 'key', servers: { club: room } })
  const place = P2pRoom.open(app, 'club')
  const html = card(place, { mine: true, interested: null })
  for (const label of ['Peer hall', 'Stop notifying', 'Open room']) expect(html).toContain(label)
  expect(html).not.toContain('interested')
  app.useP2p.setState({ servers: { club: { ...room, channels: [] } } })
  expect(card(place, {})).toBe('')
})

test('a saved external event shows its location and snapshot status without live actions', () => {
  const { account } = club()
  const pending = newDownload(
    { scope: 'c:2', server: 'town', label: 'Lobby', sensitive: false },
    starts_at,
    0,
    null
  ).pending!
  const html = renderToStaticMarkup(
    <AccountProvider session={account}>
      <DownloadedRoomEvents
        copy={{
          ...pending,
          synced: starts_at + 1,
          schedule: {
            channel_id: 2,
            server: 'town',
            events: [
              {
                id: 12,
                status: 'scheduled',
                kind: 'external',
                title: 'Book club',
                description: '',
                location: 'https://example.org/meet',
                starts_at,
                ends_at: starts_at + 3600,
              },
            ],
          },
        }}
      />
    </AccountProvider>
  )
  for (const label of ['Elsewhere', 'Live when saved', 'https://example.org/meet'])
    expect(html).toContain(label)
  for (const label of ['Live now', 'Notify me', 'href=', '<button'])
    expect(html).not.toContain(label)
})
