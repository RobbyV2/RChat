import type { RoomEvent, RoomEventPage } from './api/gen'

// Unix seconds on both transports. Signed P2P operation timestamps are milliseconds.
export const EVENT_GRACE = 2 * 60 * 60
// Up to 1,000 scheduled stages per server plus one live stage in a room.
export const MAX_ROOM_EVENTS = 1001
export type EventStatus = 'scheduled' | 'live' | 'ended' | 'cancelled'
export interface EventDetails {
  title: string
  description: string
  starts_at: number
  ends_at: number | null
}
export interface ScheduledStage extends EventDetails {
  id: string
  channel: string
  status: EventStatus
  mine: boolean
  interested: number | null
  canManage: boolean
}
export interface EventList {
  events: ScheduledStage[]
  manageable: string[]
}

// Both the live server list and an offline room download page by start time.
// A reschedule can move a previously read event past the cursor. Keep the
// latest copy at its new position and take permissions from the last page.
export async function readSchedule(
  server: string,
  read: (cursor: string | null) => Promise<RoomEventPage> | null,
  channel?: number
) {
  const events = new Map<number, RoomEvent>()
  const seen = new Set<string>()
  let cursor: string | null = null
  let manageable: number[]
  do {
    const page: RoomEventPage | null = await read(cursor)
    if (!page) return { events: [], manageable: [] }
    if (
      page.events.some(
        e => e.server !== server || (channel !== undefined && e.channel_id !== channel)
      ) ||
      (page.next && (seen.has(page.next) || !page.events.length))
    )
      throw new Error('Unexpected room schedule page')
    for (const event of page.events) {
      events.delete(event.id)
      events.set(event.id, event)
    }
    if (channel !== undefined && events.size > MAX_ROOM_EVENTS)
      throw new Error('Unexpected room schedule page')
    manageable = page.manageable
    cursor = page.next
    if (cursor) seen.add(cursor)
  } while (cursor)
  return { events: [...events.values()], manageable }
}

export const eventStatus = (status: EventStatus, starts: number, now: number): EventStatus =>
  status === 'scheduled' && now >= starts + EVENT_GRACE ? 'cancelled' : status

// A moderator can start a later event early. Keep the list chronological,
// but give the stage that's actually live the room header and sidebar.
export function featuredEvent(list: EventList, now: number, channel: string) {
  let scheduled: ScheduledStage | undefined
  for (const e of list.events) {
    if (e.channel !== channel) continue
    if (e.status === 'live') return e
    if (!scheduled && eventStatus(e.status, e.starts_at, now) === 'scheduled') scheduled = e
  }
  return scheduled
}

export function relativeStart(starts: number, now: number) {
  const s = starts - now
  if (s <= 0) return 'Waiting for a moderator'
  if (s < 60) return 'in less than a minute'
  if (s < 3600) return `in ${Math.floor(s / 60)} min`
  if (s < 86400) return `in ${Math.floor(s / 3600)} h`
  const days = Math.floor(s / 86400)
  return `in ${days} day${days === 1 ? '' : 's'}`
}

export function eventProblem(e: EventDetails, now: number, previous?: number) {
  if (!e.title.trim() || [...e.title.trim()].length > 120 || /\p{Cc}/u.test(e.title.trim()))
    return 'Enter a title of 1 to 120 characters.'
  if ([...e.description].length > 1000 || e.description.includes('\0'))
    return 'Use at most 1,000 characters for the description.'
  if (
    !Number.isSafeInteger(e.starts_at) ||
    (e.starts_at !== previous && (e.starts_at < now + 300 || e.starts_at > now + 365 * 86400))
  )
    return 'Choose a start time 5 minutes to a year ahead.'
  if (
    e.ends_at !== null &&
    (!Number.isSafeInteger(e.ends_at) || e.ends_at <= e.starts_at || e.ends_at > 253402300799)
  )
    return 'Choose an end time after the start.'
  return null
}

export const stageNotice = (what: string) => {
  switch (what) {
    case 'moved':
      return 'Event rescheduled'
    case 'cancelled':
      return 'Event cancelled'
    case 'started':
      return 'Live now'
    default:
      return 'Scheduled for now'
  }
}
