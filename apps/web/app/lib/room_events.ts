import type { RoomEvent, RoomEventPage } from './api/gen'

// Unix seconds on both transports. Signed P2P operation timestamps are milliseconds.
export const EVENT_GRACE = 2 * 60 * 60
// Up to 1,000 scheduled or timed events and one live stage in a room.
export const MAX_ROOM_EVENTS = 1001
export type EventStatus = 'scheduled' | 'live' | 'ended' | 'cancelled'
export type EventKind = 'stage' | 'voice' | 'channel' | 'external'
export type Recurrence = 'daily' | 'weekly' | 'biweekly' | 'monthly'
export interface EventDetails {
  kind?: EventKind
  location?: string | null
  repeat_starts?: number[]
  title: string
  description: string
  starts_at: number
  ends_at: number | null
}
export const eventKind = (event: Pick<EventDetails, 'kind'>): EventKind => event.kind ?? 'stage'

const labels = { stage: 'Stage', voice: 'Voice', channel: 'Text channel', external: 'Elsewhere' }
export const eventKindLabel = (event: Pick<EventDetails, 'kind'>) => labels[eventKind(event)]

// Work from the first local calendar date for every occurrence. A short month
// can clamp one occurrence to its last day without shifting the rest of the series.
export function repeatStarts(starts: number, recurrence: Recurrence, count: number): number[] {
  if (!Number.isSafeInteger(count) || count < 2 || count > 12)
    throw new Error('Choose 2 to 12 dates.')
  const first = new Date(starts * 1000)
  if (!Number.isSafeInteger(starts) || !Number.isFinite(first.getTime()))
    throw new Error('Choose a valid start time.')
  const dates: number[] = []
  for (let i = 1; i < count; i++) {
    const next = new Date(first)
    if (recurrence === 'monthly') {
      next.setMonth(first.getMonth() + i + 1, 0)
      next.setDate(Math.min(first.getDate(), next.getDate()))
    } else {
      const days = { daily: 1, weekly: 7, biweekly: 14 }[recurrence]
      next.setDate(first.getDate() + days * i)
    }
    if (
      !Number.isFinite(next.getTime()) ||
      next.getHours() !== first.getHours() ||
      next.getMinutes() !== first.getMinutes()
    )
      throw new Error('A clock change skips this time. Choose a different time.')
    dates.push(next.getTime() / 1000)
  }
  return dates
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
  timed?: boolean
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
  let timed = true
  do {
    const page: RoomEventPage | null = await read(cursor)
    if (!page) return { events: [], manageable: [] }
    timed &&= 'timed' in page && page.timed === true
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
  return { events: [...events.values()], manageable, ...(timed && { timed }) }
}

export const eventStatus = (status: EventStatus, starts: number, now: number): EventStatus =>
  status === 'scheduled' && now >= starts + EVENT_GRACE ? 'cancelled' : status

export function statusAt(
  event: Pick<ScheduledStage, 'status' | 'starts_at' | 'ends_at' | 'kind'>,
  now: number
): EventStatus {
  if (eventKind(event) === 'stage') return eventStatus(event.status, event.starts_at, now)
  if (event.status === 'ended' || event.status === 'cancelled') return event.status
  if (event.ends_at !== null && event.ends_at <= now) return 'ended'
  return event.status === 'live' || event.starts_at <= now ? 'live' : 'scheduled'
}

// A moderator can start a later event early. Keep the list chronological,
// but give the stage that's actually live the room header and sidebar.
export function featuredEvent(list: EventList, now: number, channel: string) {
  let scheduled: ScheduledStage | undefined
  for (const e of list.events) {
    if (e.channel !== channel) continue
    const status = statusAt(e, now)
    if (status === 'live') return e.status === status ? e : { ...e, status }
    if (!scheduled && status === 'scheduled') scheduled = e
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
  const kind = eventKind(e)
  const location = e.location?.trim() ?? ''
  if (kind === 'external' && (!location || [...location].length > 100 || /\p{Cc}/u.test(location)))
    return 'Enter a meeting place of 1 to 100 characters.'
  if (kind !== 'external' && location) return 'Only events elsewhere need a meeting place.'
  if (kind !== 'stage' && e.ends_at === null) return 'Choose an end time.'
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
  if (e.repeat_starts?.length) {
    if (e.repeat_starts.length > 11 || previous !== undefined)
      return 'Repeat up to 12 dates when creating an event.'
    const duration = (e.ends_at ?? e.starts_at) - e.starts_at
    let last = e.starts_at
    for (const next of e.repeat_starts) {
      if (!Number.isSafeInteger(next) || next <= last || next < last + duration)
        return 'Choose separate dates without overlapping times.'
      if (next > now + 365 * 86400 || next + duration > 253402300799)
        return 'Choose dates within the next year.'
      last = next
    }
  }
  return null
}

export const stageNotice = (what: string) => {
  switch (what) {
    case 'moved':
      return 'Event rescheduled'
    case 'cancelled':
      return 'Event cancelled'
    case 'started':
    case 'live':
      return 'Live now'
    default:
      return 'Scheduled for now'
  }
}
