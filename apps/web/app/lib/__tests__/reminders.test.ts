import { afterEach, describe, expect, test } from 'bun:test'
import {
  aheadText,
  CHECK_MS,
  dueOf,
  heldReminders,
  parseRemind,
  runHeld,
  type HeldReminder,
} from '../reminders'
import { memoryStorage } from './fixtures'

const home = { scoped: (key: string) => key }

afterEach(() => memoryStorage.clear())

// A clock the test moves: `every` callbacks run as time passes.
const clockAt = (start: number) => {
  let now = start
  const timers: { ms: number; next: number; fn: () => void }[] = []
  return {
    now: () => now,
    every: (ms: number, fn: () => void) => {
      const t = { ms, next: now + ms, fn }
      timers.push(t)
      return () => void timers.splice(timers.indexOf(t), 1)
    },
    advance: (ms: number) => {
      now += ms
      for (const t of timers)
        while (t.next <= now) {
          t.next += t.ms
          t.fn()
        }
    },
    count: () => timers.length,
  }
}

describe('reminder times', () => {
  test('each choice is due when it says, in the device time zone', () => {
    const wed = new Date(2026, 11, 2, 15, 30).getTime()
    expect(dueOf('20m', wed) - wed).toBe(20 * 60_000)
    expect(dueOf('3h', wed) - wed).toBe(3 * 3_600_000)
    expect(new Date(dueOf('tomorrow', wed))).toEqual(new Date(2026, 11, 3, 9, 0))
    expect(new Date(dueOf('monday', wed))).toEqual(new Date(2026, 11, 7, 9, 0))
    const mon = new Date(2026, 11, 7, 8, 0).getTime()
    expect(new Date(dueOf('monday', mon))).toEqual(new Date(2026, 11, 14, 9, 0))
  })

  test('the palette reads remind me in a time and a note', () => {
    expect(parseRemind('remind me in 2h stretch')).toEqual({ inMs: 7_200_000, note: 'stretch' })
    expect(parseRemind('Remind me in 20 minutes')).toEqual({ inMs: 1_200_000, note: '' })
    expect(parseRemind('remind me in 3d call mum')?.inMs).toBe(3 * 86_400_000)
    for (const no of ['remind me in 30s', 'remind me in 0m', 'remind me in 999d', 'remind me 2h'])
      expect(parseRemind(no)).toBeNull()
    expect([aheadText(20 * 60_000), aheadText(3_600_000), aheadText(3 * 86_400_000)]).toEqual([
      'in 20 minutes',
      'in 1 hour',
      'in 3 days',
    ])
  })
})

describe('reminders this device holds', () => {
  test('they fire once when due, say missed for the ones due before the start, and snooze', () => {
    const book = heldReminders(home, 'alice')
    const t = 1_000_000
    const at = (id: string, dueAt: number) =>
      book.add({ id, dueAt, note: id, room: 'r1', channel: 'c1', message: 'm1' })
    at('late', t - 5)
    at('soon', t + 60_000)
    expect(heldReminders(home, 'bob').list()).toEqual([])
    const told: [string, boolean][] = []
    const clock = clockAt(t)
    const stop = runHeld(book, clock, (r: HeldReminder, missed) => told.push([r.id, missed]))
    expect(told).toEqual([['late', true]])
    clock.advance(CHECK_MS)
    expect(told).toHaveLength(1)
    clock.advance(60_000)
    expect(told).toEqual([
      ['late', true],
      ['soon', false],
    ])
    expect(book.list().every(r => r.delivered)).toBe(true)
    book.snooze('soon', clock.now() + 60_000)
    clock.advance(60_000)
    expect(told.at(-1)).toEqual(['soon', false])
    book.remove('late')
    expect(book.list().map(r => r.id)).toEqual(['soon'])
    stop()
    expect(clock.count()).toBe(0)
  })

  test('a stored list that cannot be read is none', () => {
    memoryStorage.setItem('rchat_reminders:alice', '{"v":1,"list":"nope"}')
    expect(heldReminders(home, 'alice').list()).toEqual([])
  })
})
