import { IDBFactory } from 'fake-indexeddb'
import { afterEach, describe, expect, test } from 'bun:test'
import {
  aheadText,
  CHECK_MS,
  dueOf,
  heldReminders,
  parseRemind,
  runHeld,
  reminderTable,
  forgetReminders,
  type HeldReminder,
} from '../reminders'
import { memoryStorage } from './fixtures'
import { webRecordsOn } from '../platform/web_records'

const keys = (name: string, origin = 'https://chat.test') => ({
  local: (base: string) => base + ':' + name,
  exactAccount: () => JSON.stringify([origin, name]),
})
const alice = keys('alice')
const stored = () => {
  const idb = new IDBFactory()
  return () => webRecordsOn(() => idb)
}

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
    advance: async (ms: number) => {
      now += ms
      for (const t of timers)
        while (t.next <= now) {
          t.next += t.ms
          await t.fn()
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
  const reminder = (id: string, dueAt: number) => ({
    id,
    dueAt,
    note: id,
    room: 'room',
    channel: null,
    message: null,
  })

  test('they fire once, report missed times and snooze across restarts', async () => {
    const store = stored()
    const book = heldReminders(alice, store())
    const t = 1_000_000
    await book.add(reminder('late', t - 5))
    await book.add(reminder('soon', t + 60_000))
    const next = store()
    expect(await heldReminders(keys('bob'), next).list()).toEqual([])
    expect(await heldReminders(keys('alice', 'https://other.test'), next).list()).toEqual([])
    const told: [string, boolean][] = []
    const clock = clockAt(t)
    const runner = runHeld(
      book,
      clock,
      (r: HeldReminder, missed) => told.push([r.id, missed]),
      e => {
        throw e
      }
    )
    await runner.ready
    expect(told).toEqual([['late', true]])
    await clock.advance(CHECK_MS)
    expect(told).toHaveLength(1)
    await clock.advance(60_000)
    expect(told).toEqual([
      ['late', true],
      ['soon', false],
    ])
    const later = heldReminders(alice, next)
    expect((await later.list()).every(r => r.delivered)).toBe(true)
    await later.snooze('soon', clock.now() + 60_000)
    await clock.advance(60_000)
    expect(told).toHaveLength(3)
    expect(told.at(-1)).toEqual(['soon', false])
    await later.remove('late')
    expect((await heldReminders(alice, store()).list()).map(r => r.id)).toEqual(['soon'])
    runner.stop()
    expect(clock.count()).toBe(0)
  })

  test('other windows cannot repeat, resurrect or deliver a snoozed reminder', async () => {
    const store = stored()
    const a = heldReminders(alice, store())
    const b = heldReminders(alice, store())
    await a.add(reminder('due', 1))
    const [entry] = await a.list()
    const wins = await Promise.all([a.delivered(entry), b.delivered(entry)])
    expect(wins.filter(Boolean)).toHaveLength(1)
    await b.snooze(entry.id, 200)
    expect(await a.delivered(entry)).toBe(false)
    await a.remove(entry.id)
    expect(await b.snooze(entry.id, 400)).toBe(false)
    expect(await b.list()).toEqual([])
  })

  test('stopping during a delivery leaves the reminder for its account on restart', async () => {
    const store = stored()
    const book = heldReminders(alice, store())
    const other = heldReminders(keys('bob'), store())
    await book.add(reminder('due', 1))
    await other.add(reminder('due', 1))
    await other.delivered((await other.list())[0])
    const clock = clockAt(10)
    const told: string[] = []
    const tell = (r: HeldReminder) => told.push(r.id)
    const fail = (error: unknown) => {
      throw error
    }
    const runner = runHeld(
      {
        ...book,
        delivered: async r => {
          const claimed = await book.delivered(r)
          runner.stop()
          return claimed
        },
      },
      clock,
      tell,
      fail
    )
    await runner.ready
    expect(told).toEqual([])
    expect(clock.count()).toBe(0)
    expect((await other.list())[0].delivered).toBe(true)
    const next = runHeld(heldReminders(alice, store()), clock, tell, fail)
    await next.ready
    next.stop()
    expect(told).toEqual(['due'])
  })

  test('releasing a delivery leaves a newer delivery or dismissal alone', async () => {
    const store = stored()
    const a = heldReminders(alice, store())
    const b = heldReminders(alice, store())
    await a.add(reminder('due', 1))
    const [first] = await a.list()
    await a.delivered(first)
    await b.snooze(first.id, 200)
    const [later] = await b.list()
    await b.delivered(later)
    await a.release(first)
    expect(await b.list()).toEqual([{ ...later, delivered: true }])
    await b.remove(first.id)
    await a.release(later)
    expect(await b.list()).toEqual([])
  })

  test('phone notifications follow add, startup, snooze and removal', async () => {
    const records = stored()()
    const called: (number | null)[] = []
    const book = heldReminders(alice, records, async (_scope, _id, at) => {
      called.push(at)
    })
    await book.add(reminder('a', 2000))
    await book.sync(1000)
    await book.snooze('a', 3000)
    await book.sync(4000)
    await book.remove('a')
    await book.sync(1000)
    expect(called).toEqual([2000, 2000, 3000, null])
  })

  test('forgetting an account cancels only its own alarms and removes the records', async () => {
    const records = stored()()
    const calls: string[] = []
    const a = heldReminders(alice, records)
    const b = heldReminders(keys('bob'), records)
    await a.add(reminder('first', 1000))
    await b.add(reminder('other', 2000))
    await forgetReminders(
      alice.exactAccount(),
      async (_scope, id, at) => {
        expect(at).toBeNull()
        calls.push(id)
      },
      records
    )
    expect(calls).toEqual(['first'])
    expect(await a.list()).toEqual([])
    expect(await b.list()).toHaveLength(1)
  })

  test('without IndexedDB the same username at a different origin keeps its own reminders', async () => {
    const records = webRecordsOn(() => undefined)
    const a = heldReminders(alice, records)
    const b = heldReminders(keys('alice', 'http://chat.test'), records)
    await a.add(reminder('first', 1000))
    await b.add(reminder('second', 2000))
    const calls: string[] = []
    await forgetReminders(
      alice.exactAccount(),
      async (_scope, id, at) => {
        expect(at).toBeNull()
        calls.push(id)
      },
      records
    )
    expect(calls).toEqual(['first'])
    expect(await a.list()).toEqual([])
    expect((await b.list()).map(r => r.id)).toEqual(['second'])
  })

  test('a stored list that cannot be read is none', async () => {
    memoryStorage.setItem('rchat_reminders:alice', '{"v":1,"list":"nope"}')
    expect(await heldReminders(alice, stored()()).list()).toEqual([])
  })

  test('moves the old list once and accepts encrypted message pointers with null fields', async () => {
    const store = stored()
    const records = store()
    const old = { ...reminder('old', 1000), delivered: false }
    const key = 'rchat_reminders:alice'
    memoryStorage.setItem(key, JSON.stringify({ v: 1, list: [old] }))
    const book = heldReminders(alice, records)
    expect(await book.list()).toEqual([old])
    expect(memoryStorage.getItem(key)).toBeNull()
    const table = records.open(reminderTable(alice.exactAccount()))
    expect(await table.count()).toBe(1)
    await book.snooze('old', 3000)
    memoryStorage.setItem(key, JSON.stringify({ v: 1, list: [old] }))
    expect(await heldReminders(alice, store()).list()).toEqual([{ ...old, dueAt: 3000 }])
    expect(memoryStorage.getItem(key)).toBeNull()
  })

  test('a temporary memory store keeps the durable local list until migration succeeds', async () => {
    const key = reminderTable(alice.exactAccount())
    const book = heldReminders(
      alice,
      webRecordsOn(() => undefined)
    )
    await book.add(reminder('old', 500))
    expect(memoryStorage.getItem(key)).not.toBeNull()
    const records = stored()()
    const table = records.open(reminderTable(alice.exactAccount()))
    const broken = heldReminders(alice, {
      ...records,
      open: <T extends { id: string; at: number }>(name: string) => ({
        ...records.open<T>(name),
        revise: async () => {
          throw new Error('Storage full')
        },
      }),
    })
    await expect(broken.list()).rejects.toThrow('Storage full')
    expect(memoryStorage.getItem(key)).not.toBeNull()
    expect(await table.count()).toBe(0)
    expect(await heldReminders(alice, records).list()).toHaveLength(1)
    expect(memoryStorage.getItem(key)).toBeNull()
  })
})
