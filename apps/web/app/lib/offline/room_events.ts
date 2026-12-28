import { ask, ops, sendTo } from '../asks'
import type { AccountSession } from '../client/session'
import { eventProblem, MAX_ROOM_EVENTS, readSchedule } from '../room_events'
import { choice, int, obj, str, type Infer } from '../schema'

// A read-only snapshot. Never copy moderator rights, author names or the
// member's reminder choice into the offline schedule.
const seconds = int({ min: 1, max: 253402300799 })
const savedEvent = obj({
  id: int({ min: 1 }),
  kind: choice('stage', 'voice', 'channel', 'external').optional(),
  location: str({ min: 1, max: 200 }).nullable().optional(),
  title: str({ min: 1, max: 240 }),
  description: str({ max: 2000 }),
  starts_at: seconds,
  ends_at: seconds.nullable(),
  status: choice('live', 'scheduled'),
}).refine(
  e => (e.kind === 'external' || e.location == null) && !eventProblem(e, 0, e.starts_at),
  'a scheduled room event'
)

export const roomSchedule = obj({
  server: str({ min: 1, max: 512 }),
  channel_id: int({ min: 1 }),
  events: savedEvent.array({ max: MAX_ROOM_EVENTS }),
}).refine(s => new Set(s.events.map(e => e.id)).size === s.events.length, 'a room schedule')
export type RoomSchedule = Infer<typeof roomSchedule>

export async function downloadSchedule(
  account: AccountSession,
  server: string,
  id: number,
  signal: AbortSignal,
  beforeNext: () => Promise<void>
): Promise<RoomSchedule> {
  const { events } = await readSchedule(
    server,
    async cursor => {
      if (cursor) await beforeNext()
      signal.throwIfAborted()
      return sendTo(
        account,
        ask.call(ops.channel_events, { path: { id }, query: { cursor }, signal })
      )
    },
    id
  )
  signal.throwIfAborted()
  const result = roomSchedule.parse({ server, channel_id: id, events })
  if (!result.ok) throw new Error('Invalid room schedule')
  return result.value
}
