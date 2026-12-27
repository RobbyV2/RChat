import { describe, expect, test } from 'bun:test'
import { EVENT_GRACE, eventProblem, eventStatus, relativeStart } from '../room_events'
import {
  eventKey,
  eventWinners,
  nextEvent,
  readEvent,
  reminderFor,
  type EventWrite,
} from '../p2p/room_events'

const details = (
  over: Partial<{
    title: string
    description: string
    starts_at: number
    ends_at: number | null
  }> = {}
) => ({
  title: 'Town hall',
  description: 'Details',
  starts_at: 10_300,
  ends_at: null,
  ...over,
})

const write = (over: Partial<EventWrite> = {}): EventWrite => ({
  ch: 'chan123456A',
  id: 'event12345A',
  v: 1,
  title: 'Town hall',
  desc: 'Details',
  starts: 10_300,
  status: 'scheduled',
  ts: 10_000_000,
  op: 'op12345',
  by: 'alice',
  ...over,
})

describe('hosted room event display rules', () => {
  test('validates bounds and derives expiry', () => {
    expect(eventProblem(details({ starts_at: 10_299 }), 10_000)).toContain('5 minutes')
    expect(eventProblem(details({ title: 'x'.repeat(121) }), 10_000)).toContain('title')
    expect(eventProblem(details({ ends_at: 10_299 }), 10_000)).toContain('end')
    expect(eventStatus('scheduled', 10_000, 10_000 + EVENT_GRACE)).toBe('cancelled')
    expect(relativeStart(10_060, 10_000)).toBe('in 1 min')
  })
})

describe('P2P room event operations', () => {
  test('accepts canonical events and picks the highest version once per channel', () => {
    const a = write()
    const b = write({ v: 2, title: 'Updated', op: 'op12346' })
    expect(readEvent(a)).toMatchObject({ id: a.id, ch: a.ch })
    expect(eventKey(a)).toBe(`${a.ch}/${a.id}`)
    expect(eventWinners([a, b, a], 10_000)).toEqual([b])
  })

  test('requires a current event for edits, start and end', () => {
    const current = [write()]
    expect(() =>
      nextEvent(
        {
          action: 'edit',
          ch: current[0].ch,
          id: current[0].id,
          details: details({ starts_at: 10_400 }),
        },
        current,
        10_000,
        () => 'event12345E'
      )
    ).not.toThrow()
    expect(() =>
      nextEvent(
        { action: 'start', ch: current[0].ch, id: current[0].id },
        current,
        10_000,
        () => 'event12345E'
      )
    ).not.toThrow()
    expect(() =>
      nextEvent(
        { action: 'end', ch: current[0].ch, id: current[0].id },
        current,
        10_000,
        () => 'event12345E'
      )
    ).toThrow()
  })

  test('local Notify me fires once for due and live updates', () => {
    const scheduled = write()
    expect(reminderFor(scheduled, {}, 10_299)).toBeNull()
    const due = reminderFor(scheduled, {}, 10_300)
    expect(due?.kind).toBe('due')
    if (due?.kind !== 'due') throw new Error('Missing scheduled reminder')
    expect(reminderFor(scheduled, due.next, 10_300)).toBeNull()
    const live = reminderFor({ ...scheduled, status: 'live', op: 'op12347' }, due.next, 10_301)
    expect(live?.kind).toBe('started')
  })
})

test('a later version wins across clocks and tied writes resolve the same way in either order', () => {
  const old = write({ ts: 30_000_000 })
  const first = write({ v: 2, ts: 1, op: 'A', status: 'cancelled' })
  const last = write({ v: 2, ts: 1, op: 'B', title: 'Replacement' })
  const other = write({ ch: 'other12345A', starts: 12_000 })
  for (const writes of [
    [first, old, last, other],
    [other, last, old, first],
  ])
    expect(eventWinners(writes, 10_000)).toEqual([last, other])
  for (const patch of [
    { v: 0 },
    { v: Infinity },
    { title: ' ' },
    { starts: 1.5 },
    { ends: 10_300 },
    { status: 'other' },
    { ch: 'bad' },
  ])
    expect(readEvent({ ...old, ...patch })).toBeNull()
})

test('a delayed sign cannot revive an expired schedule and a moved event rearms its timer', () => {
  const scheduled = write()
  const expires = scheduled.starts + EVENT_GRACE
  expect(eventWinners([scheduled], expires)[0].status).toBe('cancelled')
  expect(reminderFor(scheduled, {}, expires)?.kind).toBe('remove')
  expect(() =>
    nextEvent(
      { action: 'start', id: scheduled.id, ch: scheduled.ch },
      [scheduled],
      expires,
      () => scheduled.id
    )
  ).toThrow()
  const moved = write({ starts: 12_000 })
  expect(reminderFor(moved, { due: scheduled.starts }, 11_999)).toBeNull()
  expect(reminderFor(moved, { due: scheduled.starts }, 12_000)?.kind).toBe('due')
  expect(eventStatus('live', scheduled.starts, expires)).toBe('live')
})
