import { copyText } from './clipboard'
import { sharing } from './platform'
import { allowsAccountOrigin } from './client/hosted_policy'
import { normalizeOrigin, privateHost } from './instances'
import { placeShareUrl } from './message_links'
import { roomName, visibleRoom, type EventPlace } from './place/room_events'
import { eventKind, type ScheduledStage } from './room_events'
import { eventId } from './room_event_fragment'
import { digestHex } from './sha256'

export { parseEventFragment } from './room_event_fragment'

export function canShareEvent(place: EventPlace, event: ScheduledStage) {
  const { account } = place
  const s = account.store.getState()
  return (
    !!s.me &&
    !s.guest &&
    !s.authExpired &&
    !s.signedOut &&
    !s.policyPending &&
    !s.streamer &&
    (event.status === 'scheduled' || event.status === 'live') &&
    allowsAccountOrigin(account.conn.origin) &&
    (place.kind === 'p2pRoom' || (eventId(event.id) && eventId(event.channel))) &&
    visibleRoom(place, event.channel, eventKind(event))
  )
}

// The account's public site is the only destination, including for off-site events.
export function eventShareLink(place: EventPlace, event: ScheduledStage): string | null {
  if (place.kind !== 'hostedServer' || !canShareEvent(place, event)) return null
  const { account, server } = place
  const origin = account.shareOrigin
  if (
    !server ||
    server === '.' ||
    server === '..' ||
    /[\\/?#\p{Cc}]/u.test(server) ||
    !origin ||
    normalizeOrigin(origin) !== origin ||
    privateHost(new URL(origin).hostname)
  )
    return null
  const channel = placeShareUrl(origin, {
    kind: 'channel',
    server,
    channelId: Number(event.channel),
  })
  return channel + '#event=' + event.id
}

const utf8 = new TextEncoder()

// RFC 5545 limits each physical line to 75 octets including the continuation space.
// Split between Unicode scalars so a multibyte character stays on a single line.
function fold(line: string) {
  let bytes = 0
  let out = ''
  for (const character of line) {
    const length = utf8.encode(character).length
    if (bytes + length > 75) {
      out += '\r\n '
      bytes = 1
    }
    out += character
    bytes += length
  }
  return out
}

const text = (value: string) =>
  value
    .replace(/[\\;,]/g, '\\$&')
    .replace(/\r\n?|\n/g, '\\n')
    .replace(/\p{Cc}/gu, ' ')

function utc(seconds: number) {
  if (!Number.isSafeInteger(seconds) || seconds < 0 || seconds > 253402300799)
    throw new Error('Invalid event date.')
  return new Date(seconds * 1000).toISOString().slice(0, 19).replace(/[-:]/g, '') + 'Z'
}

// No identity, routing key or attendee list is written to the file. A reschedule
// retains the same UID, even when the title, time and location all change.
export function eventCalendar(place: EventPlace, event: ScheduledStage, now: number) {
  if (!canShareEvent(place, event) || event.status !== 'scheduled') return null
  const { starts_at: start, ends_at: end } = event
  if (end !== null && end <= start) throw new Error('Invalid event end time.')
  const source =
    place.kind === 'p2pRoom'
      ? [place.kind, place.room]
      : [place.kind, place.account.shareOrigin, place.server]
  const uid = digestHex(utf8.encode(JSON.stringify([...source, event.channel, event.id])))
  const link = eventShareLink(place, event)
  const location =
    place.kind === 'hostedServer' && eventKind(event) === 'external'
      ? event.location
      : roomName(place, event.channel)
  return [
    'BEGIN:VCALENDAR',
    'VERSION:2.0',
    'PRODID:-//RChat//Events//EN',
    'BEGIN:VEVENT',
    'UID:' + uid,
    'DTSTAMP:' + utc(now),
    'DTSTART:' + utc(start),
    ...(end === null ? [] : ['DTEND:' + utc(end)]),
    'CLASS:PRIVATE',
    'SUMMARY:' + text(event.title),
    ...(event.description ? ['DESCRIPTION:' + text(event.description)] : []),
    ...(location ? ['LOCATION:' + text(location)] : []),
    ...(link ? ['URL:' + link] : []),
    'END:VEVENT',
    'END:VCALENDAR',
    '',
  ]
    .map(fold)
    .join('\r\n')
}

// Capture the originating session, then recheck room access at the time of the gesture.
export function eventShareActions(place: EventPlace, event: ScheduledStage) {
  const { account } = place
  const allowed = () => canShareEvent(place, event)
  const copy = account.lifetime.inSession(() => {
    const link = eventShareLink(place, event)
    if (link) return copyText(link, 'Event link copied', account)
  })
  const save = account.lifetime.inSession(() => {
    try {
      const data = eventCalendar(place, event, Math.floor(account.time.now() / 1000))
      if (
        !data ||
        sharing(account, allowed).saveFile('rchat-event.ics', data, 'text/calendar;charset=utf-8')
      )
        return
    } catch {
      // Keep titles, links and other event details out of error messages.
    }
    account.store.getState().setError('Could not save this calendar event.')
  })
  return { copy, save }
}
