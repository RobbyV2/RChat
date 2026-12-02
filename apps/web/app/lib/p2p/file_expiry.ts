import { int, obj } from '../schema'
import { CUSTOM_MAX, CUSTOM_MIN } from '../upload_expiry'

// How long a room keeps its files, as its `files` register holds it: `{keep}` in seconds after a
// message is posted, 0 for until removed, the stored form of the shared file expiry choice. The
// instance's own time and cap play no part here.

export const FILE_EXPIRED_TEXT = 'This file expired'
export const FILE_KEEP_TEXT = 'Choose a time from 1 hour to 365 days'

// The room's files are looked over this often, and once when the app starts.
export const SWEEP_MS = 3_600_000

const KEEP = obj({ keep: int({ min: CUSTOM_MIN, max: CUSTOM_MAX }) })

// Seconds a room keeps a file; 0 when it keeps them until removed. A register nobody wrote, or
// one that is malformed, keeps them.
export const parseFileKeep = (raw: unknown): number => {
  const result = KEEP.parse(raw)
  return result.ok ? result.value.keep : 0
}

// Whether `keep` is a time a room may choose.
export const fileKeepOk = (keep: number) =>
  keep === 0 || (Number.isSafeInteger(keep) && keep >= CUSTOM_MIN && keep <= CUSTOM_MAX)

// The register's content for `keep`, with the fields it does not change.
export const fileKeepContent = (
  current: Record<string, unknown> | null,
  keep: number
): Record<string, unknown> => ({ ...(current ?? {}), keep })

// Whether the files of a message shown at `at` (ms) are past the room's time at `now` (ms).
export const filesExpired = (keep: number, at: number, now: number) =>
  keep > 0 && now >= at + keep * 1000
