import { isRecord } from '../bytes'
import {
  eventKind,
  eventProblem,
  eventStatus,
  type EventStatus,
  type EventDetails,
} from '../room_events'
import type { P2pState } from './app/store'

// Deleted channels can remain in the cached server view while history is retained.
export function peerEventRoom(s: P2pState, room: string, ch?: string) {
  const server = s.servers[room]
  return (
    !!s.me &&
    !!s.account &&
    s.enabled &&
    !s.reader &&
    !s.elsewhere &&
    server?.me === 'join' &&
    !server.awaitingAcl &&
    (ch === undefined || server.channels.some(c => c.id === ch && c.kind === 'voice' && !c.gone))
  )
}

export type PeerEventChange =
  | { action: 'create'; ch: string; details: EventDetails }
  | { action: 'edit'; ch: string; id: string; details: EventDetails }
  | { action: 'start' | 'end' | 'cancel'; ch: string; id: string }

export interface PeerEvent {
  ch: string
  id: string
  v: number
  title: string
  desc: string
  starts: number
  ends?: number
  status: EventStatus
}
export type EventWrite = PeerEvent & { ts: number; op: string; by: string }

// Like the other content operations this is interpreted only at display time.
// Opaque or malformed content never changes ACL admission.
const shortId = (x: unknown): x is string =>
  typeof x === 'string' && /^[a-zA-Z0-9_-]{10}[AEIMQUYcgkosw048]$/.test(x)

export function readEvent(value: unknown): PeerEvent | null {
  if (!isRecord(value)) return null
  if (
    (value.kind !== undefined && value.kind !== 'stage') ||
    value.location != null ||
    value.repeat_starts != null
  )
    return null
  const { id, ch, v, title, desc, starts, ends, status } = value
  if (
    !shortId(id) ||
    !shortId(ch) ||
    typeof v !== 'number' ||
    !Number.isSafeInteger(v) ||
    v < 1 ||
    typeof title !== 'string' ||
    typeof desc !== 'string' ||
    typeof starts !== 'number' ||
    starts <= 0 ||
    starts > 253402300799 ||
    (ends !== undefined && typeof ends !== 'number') ||
    (status !== 'scheduled' && status !== 'live' && status !== 'ended' && status !== 'cancelled') ||
    eventProblem({ title, description: desc, starts_at: starts, ends_at: ends ?? null }, 0, starts)
  )
    return null
  return { id, ch, v, title, desc, starts, ...(ends === undefined ? {} : { ends }), status }
}

// Colliding short ids in different channels never confer cross-room authority.
export const eventKey = (item: Pick<PeerEvent, 'ch' | 'id'>) => item.ch + '/' + item.id
export function eventWinners(ops: Iterable<EventWrite>, now: number) {
  const winners = new Map<string, EventWrite>()
  for (const op of ops) {
    const key = eventKey(op)
    const old = winners.get(key)
    if (
      !old ||
      op.v > old.v ||
      (op.v === old.v && (op.ts > old.ts || (op.ts === old.ts && op.op > old.op)))
    )
      winners.set(key, op)
  }
  return [...winners.values()]
    .map(e => ({ ...e, status: eventStatus(e.status, e.starts, now) }))
    .sort((a, b) => a.starts - b.starts || (a.op < b.op ? -1 : 1))
}

export function nextEvent(
  change: PeerEventChange,
  current: EventWrite[],
  now: number,
  newId: () => string
): PeerEvent {
  const { ch, action } = change
  const old = action === 'create' ? undefined : current.find(e => e.ch === ch && e.id === change.id)
  if (
    action !== 'create' &&
    (!old || eventStatus(old.status, old.starts, now) !== (action === 'end' ? 'live' : 'scheduled'))
  )
    throw new Error('This event has changed. Open it again.')
  if (action === 'create' && current.filter(e => e.status === 'scheduled').length >= 50)
    throw new Error('This server has too many upcoming events.')
  if (action === 'start' && current.some(e => e.ch === ch && e.status === 'live'))
    throw new Error('An event is already live here.')
  const details =
    'details' in change
      ? change.details
      : {
          title: old!.title,
          description: old!.desc,
          starts_at: old!.starts,
          ends_at: old!.ends ?? null,
        }
  // Peers understand this signed operation as a stage. Never silently
  // downgrade a different venue or discard the dates of a series.
  if (eventKind(details) !== 'stage' || details.location || details.repeat_starts?.length)
    throw new Error('Peer servers support individual stage events only.')
  const problem = eventProblem(details, now, old?.starts)
  if (problem) throw new Error(problem)
  const out: PeerEvent = {
    ch,
    id: old?.id ?? newId(),
    v: (old?.v ?? 0) + 1,
    title: details.title.trim().normalize('NFC'),
    desc: details.description.normalize('NFC'),
    starts: details.starts_at,
    ...(details.ends_at !== null ? { ends: details.ends_at } : {}),
    status:
      action === 'start'
        ? 'live'
        : action === 'end'
          ? 'ended'
          : action === 'cancel'
            ? 'cancelled'
            : 'scheduled',
  }
  if (!readEvent(out)) throw new Error('Invalid room event.')
  return out
}

export type LocalInterest = { due?: number; live?: string }
// Persist the delivered start time, not the edit version. Changing a description
// cannot retrigger a reminder. Moving the start rearms it.
export function reminderFor(e: EventWrite, previous: LocalInterest, now: number) {
  const status = eventStatus(e.status, e.starts, now)
  if (status === 'cancelled' || status === 'ended') return { kind: 'remove' as const }
  if (status === 'live' && !previous.live)
    return { kind: 'started' as const, next: { ...previous, live: e.op } }
  if (status === 'scheduled' && now >= e.starts && previous.due !== e.starts)
    return { kind: 'due' as const, next: { ...previous, due: e.starts } }
  return null
}
