// Disappearing messages: the timers, their windows, and the keys that are ratcheted and deleted
// window by window. Times are in seconds.

import { expand } from '@noble/hashes/hkdf.js'
import { sha256 } from '@noble/hashes/sha2.js'
import { cat, lp, u32 } from './bytes'

// The timers a message can carry, in seconds.
export const TIMERS = [300, 3_600, 28_800, 86_400, 604_800, 2_592_000] as const
export type Timer = (typeof TIMERS)[number]

// How far a server time may run from a device's own.
export const SLACK_SECS = 300

export const isTimer = (n: number): n is Timer => (TIMERS as readonly number[]).includes(n)

// The key of a timer's first window in an epoch.
export const timerKey = (ephemeralRoot: Uint8Array, timer: number) =>
  expand(sha256, ephemeralRoot, cat(lp('rchat ephemeral timer v1'), u32(timer)), 32)

// The key of the window after the one `k` belongs to.
export const step = (k: Uint8Array) => expand(sha256, k, lp('rchat ephemeral step v1'), 32)

// The window of `timer` that holds the time `at` in an epoch that started at `start`.
export const windowOf = (start: number, timer: number, at: number) =>
  Math.min(0xffffffff, Math.floor(Math.max(0, at - start) / Math.max(1, timer)))

// An epoch's start: the server's time for its commit, held to the device's own time when it merged
// that commit plus the slack.
export const clampStart = (serverStart: number, mergedAt: number) =>
  Math.min(serverStart, mergedAt + SLACK_SECS)

// When a window's key is deleted: once every message sealed in it has expired, and never later
// than twice the timer after the device first derived it.
export const deleteAt = (start: number, timer: number, window: number, firstDerived: number) =>
  Math.min(start + (window + 1) * timer + timer + SLACK_SECS, firstDerived + 2 * timer + SLACK_SECS)
