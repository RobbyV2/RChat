import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { EventActions } from '../../components/room/event_actions'
import { client } from '../client/client'
import { sharing, setSharing } from '../platform'
import { own } from './helpers/fixture'
import { AccountProvider } from '../client/react'
import { HostedServer, P2pRoom } from '../place/place'
import type { EventPlace } from '../place/room_events'
import {
  eventCalendar,
  eventShareActions,
  eventShareLink,
  parseEventFragment,
} from '../room_event_share'
import type { ScheduledStage } from '../room_events'
import type { InstanceInfo } from '../types'
import { me, serverDetail, summary, textChannel } from './fixtures'
import { peerChannelView, peerServerView } from './helpers/server_view'
import { createPeerFixture } from './peer_fixture'
import { testAccount } from './test_account'

const start = Date.UTC(2028, 1, 29, 23, 30, 45) / 1000
const now = start - 3600
const event: ScheduledStage = {
  id: '7',
  channel: '42',
  status: 'scheduled',
  title: 'Private town hall',
  description: 'Local program',
  starts_at: start,
  ends_at: start + 3600,
  mine: false,
  interested: 0,
  canManage: false,
}

function hosted(origin = 'https://chat.example') {
  const account = testAccount('reader', origin)
  account.store.setState(s => ({
    guest: false,
    me: me('reader', { servers: [summary('club')] }),
    settings: { ...s.settings, room_events: true },
    servers: {
      club: serverDetail('club', {
        channels: [
          { ...textChannel(42), kind: 'voice', name: 'Private voice' },
          { ...textChannel(43), name: 'Announcements' },
        ],
      }),
    },
  }))
  return HostedServer.open(account, 'club')
}

const actions = (place: EventPlace, item: ScheduledStage) =>
  renderToStaticMarkup(
    <AccountProvider session={place.account}>
      <EventActions place={place} event={item} />
    </AccountProvider>
  )

const unfolded = (file: string) => file.replaceAll('\r\n ', '')
const uid = (file: string) => /^UID:(.+)$/m.exec(unfolded(file))?.[1]

test('one canonical event id, with no additional input, selects a channel event', () => {
  expect(parseEventFragment('#event=7')).toBe('7')
  expect(parseEventFragment('#event=9007199254740991')).toBe('9007199254740991')
  for (const hash of [
    '',
    'event=7',
    '#event=',
    '#event=0',
    '#event=01',
    '#event=-1',
    '#event=1.0',
    '#event=1e3',
    '#event=%37',
    '#event=9007199254740992',
    '#event=7&event=9',
    '#event=7#other',
    '#event=7?guest=1',
    '#event=7\n',
  ])
    expect(parseEventFragment(hash)).toBeNull()
})

test('links use the account share origin, contain no invitation or description and require current room access', () => {
  const place = hosted('https://hidden-origin.example')
  place.account.conn.info = { public_url: 'https://Public.example:443/' } as InstanceInfo
  const url = 'https://public.example/s/club/42/#event=7'
  expect(eventShareLink(place, event)).toBe(url)
  expect(eventShareLink(place, { ...event, kind: 'voice', status: 'live' })).toBe(url)
  expect(eventShareLink(place, { ...event, channel: '43', kind: 'channel' })).toBe(
    'https://public.example/s/club/43/#event=7'
  )
  for (const patch of [
    { id: '0' },
    { id: '01' },
    { id: '7&guest=1' },
    { channel: '42/7' },
    { channel: '43' },
    { channel: '99' },
    { status: 'ended' },
    { status: 'cancelled' },
  ] as const) {
    expect(eventShareLink(place, { ...event, ...patch })).toBeNull()
    expect(eventCalendar(place, { ...event, ...patch }, now)).toBeNull()
  }
  for (const change of [
    { guest: true },
    { streamer: true },
    { policyPending: true },
    { signedOut: true },
    { authExpired: true },
    { me: null },
    { me: me('reader') },
    { servers: {} },
  ]) {
    const account = hosted()
    account.account.store.setState(change)
    expect(actions(account, event)).toBe('')
    expect(eventShareLink(account, event)).toBeNull()
    expect(eventCalendar(account, event, now)).toBeNull()
  }
})

test('calendar export uses exact UTC seconds, a stable site-scoped UID and no attendee data', () => {
  const place = hosted()
  const file = eventCalendar(place, event, now)!
  expect(file).toStartWith('BEGIN:VCALENDAR\r\nVERSION:2.0\r\n')
  expect(file).toEndWith('END:VEVENT\r\nEND:VCALENDAR\r\n')
  expect(file).toContain('DTSTAMP:20280229T223045Z\r\n')
  expect(file).toContain('DTSTART:20280229T233045Z\r\n')
  expect(file).toContain('DTEND:20280301T003045Z\r\n')
  expect(file).toContain('CLASS:PRIVATE\r\n')
  expect(file).toContain('LOCATION:Private voice\r\n')
  expect(file).toContain('URL:https://chat.example/s/club/42/#event=7\r\n')
  expect(file).not.toMatch(/ATTENDEE|ORGANIZER|reader/)
  expect(file).toBe(eventCalendar(place, event, now))
  const later = eventCalendar(
    place,
    { ...event, title: 'Renamed', starts_at: start + 1, ends_at: null },
    now + 1
  )!
  expect(later).not.toContain('DTEND:')
  expect(uid(file)).toMatch(/^[a-f0-9]{64}$/)
  expect(uid(later)).toBe(uid(file))
  expect(uid(file)).not.toBe(uid(eventCalendar(hosted('https://elsewhere.example'), event, now)!))
  expect(uid(file)).not.toBe(uid(eventCalendar(place, { ...event, id: '8' }, now)!))
  expect(() => eventCalendar(place, { ...event, ends_at: start }, now)).toThrow('end time')
  expect(() => eventCalendar(place, { ...event, starts_at: NaN }, now)).toThrow('date')
})

test('fold by UTF-8 octets and escape calendar fields, including an off-site location, as text', () => {
  const place = hosted()
  const title = '🌲é'.repeat(50)
  const item: ScheduledStage = {
    ...event,
    kind: 'external',
    channel: '43',
    title,
    description: 'One, two; three\\four\r\nBEGIN:VALARM\rEND:VEVENT\nNope',
    location: 'https://elsewhere.example/;part,2\nURL:https://wrong.example',
  }
  const file = eventCalendar(place, item, now)!
  expect(file).toContain('\r\n ')
  for (const line of file.split('\r\n'))
    expect(new TextEncoder().encode(line).length).toBeLessThanOrEqual(75)
  const plain = unfolded(file)
  expect(plain).toContain('SUMMARY:' + title + '\r\n')
  expect(plain).toContain(
    'DESCRIPTION:One\\, two\\; three\\\\four\\nBEGIN:VALARM\\nEND:VEVENT\\nNope\r\n'
  )
  expect(plain).toContain(
    'LOCATION:https://elsewhere.example/\\;part\\,2\\nURL:https://wrong.example\r\n'
  )
  expect(plain.match(/^URL:.+$/gm)).toEqual(['URL:https://chat.example/s/club/43/#event=7'])
  expect(plain.match(/^BEGIN:/gm)).toHaveLength(2)
  expect(plain.match(/^END:/gm)).toHaveLength(2)
})

test('local-only origins and peer schedules have no link or raw peer identifiers in calendar files', () => {
  const local = hosted('http://127.0.0.1:3000')
  expect(eventShareLink(local, event)).toBeNull()
  expect(eventCalendar(local, event, now)).not.toContain('127.0.0.1')
  const app = createPeerFixture(testAccount('reader'), 'reader')
  const room = 'private-peer-routing-key'
  const item = { ...event, id: 'private-evt', channel: 'private-ch' }
  app.useP2p.setState({
    me: 'local-identity',
    account: 'reader',
    enabled: true,
    servers: {
      [room]: peerServerView(room, 'local-identity', {
        channels: [peerChannelView(item.channel, 'Town hall', 'voice')],
      }),
    },
  })
  const place = P2pRoom.open(app, room)
  expect(eventShareLink(place, item)).toBeNull()
  const file = eventCalendar(place, item, now)!
  expect(file).toContain('LOCATION:Town hall')
  expect(file).not.toMatch(/URL:|private-peer|private-evt|private-ch|local-identity|reader/)
  expect(actions(place, item)).toContain('Add to calendar')
  expect(actions(place, item)).not.toContain('Copy event link')
  app.useP2p.setState({ enabled: false })
  expect(eventCalendar(place, item, now)).toBeNull()
})

test('the action row offers no live calendar, closed-event actions or direct external navigation', () => {
  const place = hosted()
  const html = actions(place, event)
  expect(html).toContain('Add to calendar')
  expect(html).toContain('Copy event link')
  expect(html).not.toMatch(/href=|chat\.example|Private town hall/)
  const live = actions(place, { ...event, status: 'live' })
  expect(live).toContain('Copy event link')
  expect(live).not.toContain('Add to calendar')
  expect(actions(place, { ...event, status: 'ended' })).toBe('')
  expect(actions(place, { ...event, status: 'cancelled' })).toBe('')
})

test('platform copy and save use a local file, and stale controls lose access immediately', async () => {
  const place = hosted()
  const { store, lifetime } = place.account
  const { copy, save } = eventShareActions(place, event)
  const links: string[] = []
  const files: string[][] = []
  own(client.toasts.store.getState(), saved => client.toasts.store.setState(saved, true))
  own(sharing(), setSharing)
  setSharing({
    ...sharing(),
    copyText: async url => {
      links.push(url)
      return true
    },
    saveFile: (name, data, mime) => {
      files.push([name, data, mime])
      return true
    },
  })
  await copy()
  save()
  expect(links).toEqual(['https://chat.example/s/club/42/#event=7'])
  expect(files[0][0]).toBe('rchat-event.ics')
  expect(files[0][1]).toContain('SUMMARY:Private town hall')
  expect(files[0][2]).toBe('text/calendar;charset=utf-8')
  const before = store.getState().servers
  store.setState({ servers: {} })
  await copy()
  save()
  store.setState({ servers: before })
  lifetime.endSession()
  await copy()
  save()
  expect(links).toHaveLength(1)
  expect(files).toHaveLength(1)
})
