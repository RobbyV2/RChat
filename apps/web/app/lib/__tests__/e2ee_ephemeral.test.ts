import { expect, test } from 'bun:test'
import {
  SLACK_SECS,
  TIMERS,
  clampStart,
  deleteAt,
  isTimer,
  step,
  timerKey,
  windowOf,
} from '../e2ee/ephemeral'
import { hex } from '../e2ee/bytes'

test('a server start past the merge time is held to the merge time plus the slack', () => {
  const merged = 1_700_000_000
  expect(clampStart(merged + 3_600, merged)).toBe(merged + SLACK_SECS)
  expect(clampStart(merged + 10, merged)).toBe(merged + 10)
  expect(clampStart(merged - 50, merged)).toBe(merged - 50)
})

test('each window covers one timer', () => {
  expect(windowOf(1_000, 300, 0)).toBe(0)
  expect(windowOf(1_000, 300, 1_299)).toBe(0)
  expect(windowOf(1_000, 300, 1_300)).toBe(1)
  expect(windowOf(1_000, 3_600, 1_000 + 3_600 * 5 + 1)).toBe(5)
  expect(windowOf(0, 300, Number.MAX_SAFE_INTEGER)).toBe(0xffffffff)
})

test('a key lives at most twice its timer and the slack', () => {
  const start = 1_000
  for (const t of TIMERS)
    for (let w = 0; w < 4; w++) {
      const opens = start + w * t
      expect(deleteAt(start, t, w, opens)).toBe(opens + 2 * t + SLACK_SECS)
      expect(deleteAt(start, t, w, opens - 10)).toBe(opens - 10 + 2 * t + SLACK_SECS)
      expect(deleteAt(start, t, w, opens + t)).toBe(opens + 2 * t + SLACK_SECS)
    }
})

test('each timer and each window has its own key', () => {
  const root = new Uint8Array(32).fill(8)
  const first = timerKey(root, 300)
  const keys = [first, timerKey(root, 3_600), step(first), step(step(first))].map(hex)
  expect(new Set(keys).size).toBe(4)
  expect(first).toHaveLength(32)
})

test('only the listed timers are timers', () => {
  expect(TIMERS.every(isTimer)).toBe(true)
  expect([0, 299, 301, 3_601].some(isTimer)).toBe(false)
})
