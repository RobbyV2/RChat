// The window keys of disappearing messages as a device keeps them: per group, epoch and timer,
// the key of the oldest window not yet deleted. Later windows are stepped from it when needed and
// never kept. Times are in seconds.
import { SLACK_SECS, TIMERS, clampStart, deleteAt, step, timerKey, windowOf } from './ephemeral'

export interface Ratchet {
  gid: string
  epoch: number
  timer: number
  // The window `key` belongs to.
  window: number
  key: Uint8Array
  // When the epoch started (clamped), and when it ended; null while it is the current one.
  start: number
  end: number | null
  // When this device first derived `key`, by its own clock.
  derivedAt: number
}

// The first window keys of a new epoch, for every timer, from its ephemeral root. `serverStart`
// is the server's time for the commit, `mergedAt` this device's when it merged it.
export const firstRatchets = (
  gid: string,
  epoch: number,
  root: Uint8Array,
  serverStart: number,
  mergedAt: number
): Ratchet[] =>
  TIMERS.map(timer => ({
    gid,
    epoch,
    timer,
    window: 0,
    key: timerKey(root, timer),
    start: clampStart(serverStart, mergedAt),
    end: null,
    derivedAt: mergedAt,
  }))

// Whether no message can have been sealed in `window` or later: it opens past the epoch's end.
const pastEnd = (r: Ratchet, window: number) =>
  r.end !== null && r.start + window * r.timer > r.end + SLACK_SECS

// The ratchet at `now`: keys whose time is up are stepped past and wiped. Null once no window
// left can hold a message.
export const advance = (r: Ratchet, now: number): Ratchet | null => {
  let cur = r
  while (now >= deleteAt(cur.start, cur.timer, cur.window, cur.derivedAt)) {
    const window = cur.window + 1
    const prev = cur.key
    if (pastEnd(cur, window)) {
      prev.fill(0)
      r.key.fill(0)
      return null
    }
    cur = { ...cur, window, key: step(prev), derivedAt: now }
    if (prev !== r.key) prev.fill(0)
  }
  if (cur !== r) r.key.fill(0)
  return cur
}

// The key of `window`, stepped from the kept one; null when it was deleted or the epoch can't
// hold it.
export const keyOf = (r: Ratchet, window: number): Uint8Array | null => {
  if (window < r.window || pastEnd(r, window) || window - r.window > 100_000) return null
  let k = r.key.slice()
  for (let w = r.window; w < window; w++) {
    const next = step(k)
    k.fill(0)
    k = next
  }
  return k
}

// The window a message sealed now goes in.
export const windowNow = (r: Ratchet, now: number) => windowOf(r.start, r.timer, now)
