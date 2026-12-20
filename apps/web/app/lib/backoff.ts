import { SETTING_DEFAULTS } from './admin/rows.gen'
import { sharedRules } from './perms'

const BACKOFF_BASE = SETTING_DEFAULTS.RECONNECT_BASE_MS
export const BACKOFF_CAP = SETTING_DEFAULTS.RECONNECT_CAP_MS
export const BACKOFF_FLOOR = SETTING_DEFAULTS.RECONNECT_FLOOR_MS

export const backoffDelay = (
  attempt: number,
  rand: () => number = Math.random,
  base: number = BACKOFF_BASE,
  cap: number = BACKOFF_CAP,
  floor: number = BACKOFF_FLOOR
): number => sharedRules().retry_delay(Math.max(0, attempt), rand(), base, cap, floor)

// The realtime reconnect timings an instance sets.
export interface ReconnectTimings {
  reconnect_base_ms: number
  reconnect_cap_ms: number
  reconnect_floor_ms: number
}

// The wait before reconnect `attempt` under `timings`.
export const reconnectDelay = (
  attempt: number,
  timings: ReconnectTimings,
  rand: () => number = Math.random
): number =>
  backoffDelay(
    attempt,
    rand,
    timings.reconnect_base_ms,
    timings.reconnect_cap_ms,
    timings.reconnect_floor_ms
  )

export const nextAttempt = (attempt: number, openFor: number | null, limited = false): number =>
  sharedRules().next_attempt(attempt, openFor ?? undefined, limited)

export const catchUpDelay = (
  outage: number,
  rand: () => number = Math.random,
  cap: number = BACKOFF_CAP
): number => sharedRules().catch_up_delay(outage, cap, rand())

export const due = (last: number | null, now: number, every: number): boolean =>
  last === null || now - last >= every
