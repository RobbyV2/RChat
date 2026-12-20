import { core } from './core_load'

// How long a room keeps its files, as its `files` register holds it: `{keep}` in seconds after a
// message is posted, 0 for until removed, the stored form of the shared file expiry choice. The
// instance's own time and cap play no part here.

export const FILE_EXPIRED_TEXT = 'This file expired'
export const FILE_KEEP_TEXT = 'Choose a time from 1 hour to 365 days'

// The room's files are looked over this often, and once when the app starts.
export const SWEEP_MS = 3_600_000

// A missing or malformed register keeps files until removed.
export const parseFileKeep = (raw: unknown): number => {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw) || !('keep' in raw)) return 0
  const keep = raw.keep
  return typeof keep === 'number' && fileKeepOk(keep) ? keep : 0
}

export const fileKeepOk = (keep: number) => core().fileKeepOk(keep)

// The register's content for `keep`, with the fields it does not change.
export const fileKeepContent = (
  current: Record<string, unknown> | null,
  keep: number
): Record<string, unknown> => ({ ...(current ?? {}), keep })

// Whether the files of a message shown at `at` (ms) are past the room's time at `now` (ms).
export const filesExpired = (keep: number, at: number, now: number) =>
  core().filesExpired(keep, at, now)
