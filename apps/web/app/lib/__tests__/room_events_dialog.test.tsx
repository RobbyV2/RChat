import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { EventForm } from '../../components/room/room_event_form'
import { RoomEventsDialog } from '../../components/room/room_events_dialog'
import { AccountProvider } from '../client/react'
import { HostedServer, P2pRoom } from '../place/place'
import { roomEvents, type EventPlace } from '../place/room_events'
import { eventProblem, type ScheduledStage } from '../room_events'
import { ChannelPermBit } from '../types'
import { me, serverDetail, summary, textChannel } from './fixtures'
import { peerChannelView, peerServerView } from './helpers/server_view'
import { createPeerFixture } from './peer_fixture'
import { testAccount } from './test_account'

function club() {
  const account = testAccount('host', 'https://events.example.org')
  account.store.setState(s => ({
    guest: false,
    me: me('host', { servers: [summary('club')] }),
    settings: { ...s.settings, room_events: true },
    servers: {
      club: serverDetail('club', {
        channels: [
          { ...textChannel(1), name: 'Hall', kind: 'voice' },
          { ...textChannel(2), name: 'Lobby', my_perms: ChannelPermBit.ViewChannels },
        ],
      }),
    },
  }))
  const place = HostedServer.open(account, 'club')
  const now = Math.floor(account.time.now() / 1000)
  const timed: ScheduledStage = {
    id: '21',
    channel: '2',
    kind: 'channel',
    title: 'Book club',
    description: '',
    starts_at: now + 3600,
    ends_at: now + 7200,
    status: 'scheduled',
    canManage: true,
    interested: 2,
    mine: false,
  }
  return { place, now, timed }
}

function render(
  place: EventPlace,
  events: ScheduledStage[],
  props: {
    channel?: string
    eventId?: string
    form?: 'new' | ScheduledStage
    ready?: boolean
    manageable?: string[]
    legacy?: boolean
  } = {}
) {
  const state = roomEvents(place).state
  const previous = state.initial
  const { channel, eventId, form, ready = true, manageable = ['1', '2'] } = props
  const page = {
    events,
    manageable,
    ready,
    busy: !ready,
    ...(place.kind === 'hostedServer' && !props.legacy && { timed: true }),
  }
  try {
    state.initial = () => page
    return renderToStaticMarkup(
      <AccountProvider session={place.account}>
        {form ? (
          <EventForm
            place={place}
            channel={channel}
            manageable={page.manageable}
            timed={page.timed}
            event={form === 'new' ? undefined : form}
            done={() => {}}
          />
        ) : (
          <RoomEventsDialog place={place} channel={channel} eventId={eventId} />
        )}
      </AccountProvider>
    )
  } finally {
    state.initial = previous
  }
}

test('hosted form offers only compatible channels and repeats only at creation', () => {
  const { place, timed } = club()
  const all = render(place, [], { form: 'new' })
  expect(all).toMatch(/<div[^>]*auto-fit[^>]*items-end[^>]*><label[^>]*><span[^>]*>Event type/)
  for (const label of [
    'Stage',
    'Voice',
    'Text channel',
    'Elsewhere',
    'Local time',
    'Does not repeat',
    'Daily',
    'Weekly',
    'Every two weeks',
    'Monthly',
  ])
    expect(all).toContain('>' + label)
  expect(all).not.toContain('Total events')
  const stage = render(place, [], { form: 'new', channel: '1' })
  expect(stage).toContain('Ends (optional)')
  expect(stage).toContain('Hall')
  expect(stage).not.toContain('Lobby')
  expect(stage).not.toContain('Elsewhere')
  const text = render(place, [], { form: 'new', channel: '2' })
  expect(text).toContain('Lobby')
  expect(text).toContain('Elsewhere')
  expect(text).toContain('starts and ends automatically')
  expect(text).not.toContain('Ends (optional)')
  expect(text).not.toContain('Hall')
  expect(text.match(/<input[^>]*type="datetime-local"[^>]*required/g)).toHaveLength(2)
  const edit = render(place, [], { form: { ...timed, kind: 'external', location: 'North gate' } })
  expect(edit).toContain('Location')
  expect(edit).toContain('North gate')
  expect(edit).toContain('Save changes')
  expect(edit).not.toContain('Repeat')
  expect(edit.match(/<select[^>]*disabled/g)).toHaveLength(2)
})

test('hosts without timed scheduling retain only the legacy stage editor', () => {
  const { place, timed } = club()
  const stage = { ...timed, channel: '1', kind: undefined, ends_at: null }
  const legacy = { legacy: true, manageable: ['1'] }
  for (const form of ['new', stage] as const) {
    const html = render(place, [stage], { ...legacy, form })
    expect(html).toContain('Hall')
    expect(html).toContain('Ends (optional)')
    expect(html).toContain('A moderator must start the stage')
    expect(html).not.toMatch(
      /Event type|Voice|Text channel|Elsewhere|Location|Repeat|automatically/
    )
  }
  expect(render(place, [stage], { ...legacy, channel: '1' })).toContain('Schedule event')
  expect(render(place, [stage], { ...legacy, channel: '2' })).not.toContain('Schedule event')
})

test('stage-only peer scheduling retains the optional end and local reminders', () => {
  const app = createPeerFixture(testAccount('host'), 'host')
  const channel = peerChannelView('a', 'Hall', 'voice')
  const club = peerServerView('club', 'host-key', { channels: [channel] })
  app.useP2p.setState({ enabled: true, me: 'host-key', account: 'host', servers: { club } })
  const peer = P2pRoom.open(app, 'club')
  const form = render(peer, [], { form: 'new', channel: 'a', manageable: ['a'] })
  expect(form).toContain('Ends (optional)')
  expect(form).toContain('Hall')
  expect(form).not.toMatch(/Event type|Elsewhere|Repeat|automatically/)
  expect(render(peer, [], { manageable: ['a'] })).toContain('Reminders stay on this device')
})

test('live events come first and timed text events never offer voice or stage controls', () => {
  const { place, timed, now } = club()
  const live = { ...timed, id: '22', title: 'Discussion', starts_at: now - 120 }
  const ended = { ...live, id: '23', ends_at: now, title: 'Already over' }
  const html = render(place, [timed, ended, live])
  expect(html).toMatch(/<button[^>]*aria-label="Manage event"[^>]*size-7\b/)
  expect(html.indexOf('Discussion')).toBeLessThan(html.indexOf('Book club'))
  for (const label of [
    'Live now',
    'Upcoming',
    'Open channel',
    'Start now',
    'End event',
    'Notify me',
    'Manage event',
    'Edit event',
    'Cancel event',
    'Who’s interested',
    'Add to calendar',
    'Copy event link',
  ])
    expect(html).toContain(label)
  expect(html).not.toMatch(/Already over|Open room|Join room|Start this event|@everyone/)
  const member = render(place, [{ ...live, canManage: false }], { manageable: [] })
  expect(member).toContain('Open channel')
  expect(member).not.toMatch(/End event|Manage event|Notify me|Edit event|Add to calendar/)
  const voice = render(place, [{ ...live, kind: 'voice', channel: '1' }])
  expect(voice).toContain('Join room')
  expect(voice).toContain('End event')
  expect(voice).not.toMatch(/Open channel|Start this event|On stage|Hands \(/)
})

test('the type filter stays out of short or single-kind lists and only offers visible kinds', () => {
  const { place, timed } = club()
  const text = Array.from({ length: 6 }, (_, i) => ({ ...timed, id: String(i + 1) }))
  const voice = { ...timed, channel: '1', kind: 'voice' as const }
  expect(render(place, text)).not.toContain('Filter events')
  expect(render(place, [...text.slice(0, 4), voice])).not.toContain('Filter events')
  const mixed = render(place, [...text, voice])
  for (const label of ['Filter events', 'All event types', '>Voice<', '>Text channel<'])
    expect(mixed).toContain(label)
  expect(mixed).not.toMatch(/Stage|Elsewhere|Join room/)
  expect(render(place, [...text, voice], { channel: '2' })).not.toContain('Filter events')
})

test('a link targets just one visible event and waits for the page before reporting a miss', () => {
  const { place, timed } = club()
  const html = render(place, [timed, { ...timed, id: '22', title: 'Another event' }], {
    channel: '2',
    eventId: '22',
  })
  expect(html.match(/<article[^>]*tabindex="-1"/gi)).toHaveLength(1)
  expect(html).toMatch(/<article[^>]*tabindex="-1"[^>]*>[^]*Another event/i)
  const missing = render(place, [timed], { channel: '1', eventId: timed.id })
  expect(missing).toContain('This event is no longer available')
  expect(missing).not.toContain(timed.title)
  expect(render(place, [], { ready: false, eventId: '22' })).not.toContain('no longer available')
})

test('the editor accepts Unicode titles and requires a valid end and plain meeting place', () => {
  const { timed, now } = club()
  expect(eventProblem({ ...timed, title: '🎉'.repeat(120) }, now)).toBeNull()
  for (const title of ['   ', 'a\nb', '🎉'.repeat(121)])
    expect(eventProblem({ ...timed, title }, now)).toContain('title')
  for (const kind of ['channel', 'voice', 'external'] as const) {
    const event = { ...timed, kind, location: kind === 'external' ? 'North gate' : null }
    for (const ends_at of [null, timed.starts_at, timed.starts_at - 1])
      expect(eventProblem({ ...event, ends_at }, now)).toContain('end')
  }
  for (const location of ['  ', 'x\ty', 'x'.repeat(101)])
    expect(eventProblem({ ...timed, kind: 'external', location }, now)).toContain('meeting place')
})
