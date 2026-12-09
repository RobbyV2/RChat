import { isRecord } from '../bytes'

// The newest event format this version reads, and the layers of a v2 event.
const VERSION_MAX = 2
const LAYERS: readonly unknown[] = ['a', 'c']

// Whether `ev`, the head of an event, is of a kind this version does not know: a newer format,
// or a v2 event of an unknown layer. Such an event is dropped without a strike.
export const newerEvent = (ev: unknown) =>
  isRecord(ev) &&
  ((typeof ev.v === 'number' && Number.isInteger(ev.v) && ev.v > VERSION_MAX) ||
    (ev.v === 2 && typeof ev.L === 'string' && !LAYERS.includes(ev.L)))

// Why an event that a check refused was refused. `later`: not stored for now, no strike, it may
// be fine once more is known. `newer`: of a newer version or layer, dropped at no cost and not
// asked for again. Otherwise the sender is struck: `unentitled` when it is a well-formed event
// of a room, sender or device it may not speak for, malformed else.
export type Refused = {
  ok: false
  later: boolean
  id: string | null
  newer?: boolean
  unentitled?: boolean
}

// The refusals that say the sender spoke for a room, member or device it may not.
const UNENTITLED: readonly string[] = ['room', 'sender', 'device', 'revoked', 'auth', 'server']

// The refusal of an event a validator turned down for `why`.
export const refusedFor = (why: string, id: string | null): Refused =>
  why === 'newer'
    ? { ok: false, later: false, id, newer: true }
    : { ok: false, later: false, id, unentitled: UNENTITLED.includes(why) }
