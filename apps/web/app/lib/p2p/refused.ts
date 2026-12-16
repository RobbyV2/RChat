import { jsonText } from './canonical'
import { answer, core } from './core_load'

// Whether `ev`, the head of an event, is of a kind this version does not know: a newer format,
// or a v2 event of an unknown layer. Such an event is dropped without a strike.
export const newerEvent = (ev: unknown) => core().newerEvent(jsonText(ev))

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

// The refusal of an event a validator turned down for `why`.
export const refusedFor = (why: string, id: string | null): Refused =>
  answer(core().refusedFor(why, id ?? undefined))
