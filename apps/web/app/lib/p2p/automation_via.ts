import { isRecord } from '../bytes'

// The `via` field of an op a runner posts for an automation: the doc it ran, and for a timed
// change when it is undone (ms) and what the undo puts back. Old readers ignore it, and a reader
// believes it only when the doc's author and the poster may run that op.

const ID = /^[A-Za-z0-9_-]{1,64}$/

// The doc an op runs for, with the undo of a timed change, or the press it answers.
export type Via =
  | string
  | { auto: string; until: number; was?: number }
  | { auto: string; press: string }
  | { auto: string; quarantine: string }

export const viaField = (via?: Via): { via?: Record<string, unknown> } =>
  via === undefined || via === ''
    ? {}
    : typeof via === 'string'
      ? { via: { auto: via } }
      : 'quarantine' in via
        ? { via: { auto: via.auto, quarantine: via.quarantine } }
        : 'press' in via
          ? { via: { auto: via.auto, press: via.press } }
          : {
              via: {
                auto: via.auto,
                until: via.until,
                ...(via.was !== undefined ? { was: via.was } : {}),
              },
            }

// The doc an op says it ran for, read at display only; null when it says none or can't be read.
export const viaOf = (c: Record<string, unknown>): string | null =>
  isRecord(c.via) && typeof c.via.auto === 'string' && ID.test(c.via.auto) ? c.via.auto : null

// The press a role op says it answers; null when it names none.
export const pressCauseOf = (c: Record<string, unknown>): string | null =>
  viaOf(c) !== null &&
  isRecord(c.via) &&
  typeof c.via.press === 'string' &&
  c.via.press.length > 0 &&
  c.via.press.length <= 128
    ? c.via.press
    : null

const time = (x: unknown) => typeof x === 'number' && Number.isSafeInteger(x) && x >= 0

// When the timed change of an op is undone and what the undo puts back; null for an op that
// names no doc or no well-formed end.
export const timedOf = (c: Record<string, unknown>): { until: number; was: number } | null => {
  if (viaOf(c) === null || !isRecord(c.via) || !time(c.via.until)) return null
  const was = time(c.via.was) ? (c.via.was as number) : 0
  return { until: c.via.until as number, was }
}
