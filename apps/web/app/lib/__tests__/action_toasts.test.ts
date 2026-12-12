import { expect, test } from 'bun:test'
import { createActionToasts } from '../client/action_toasts'
import { toastCountdown } from '../toast_timer'
import { ManualTime } from './helpers/test_clock'

test('a window keeps the three newest action outcomes and dismisses a single occurrence', () => {
  const toasts = createActionToasts()
  toasts.ok('First')
  toasts.ok('Copied')
  toasts.fail('Copy failed')
  toasts.ok('Copied')
  const rows = toasts.store.getState()
  expect(rows.map(r => [r.kind, r.text])).toEqual([
    ['ok', 'Copied'],
    ['fail', 'Copy failed'],
    ['ok', 'Copied'],
  ])
  toasts.dismiss(rows[0].id)
  toasts.dismiss(rows[0].id)
  expect(toasts.store.getState()).toEqual(rows.slice(1))
})

test('hover, keyboard focus and a hidden tab spend none of the remaining reading time', () => {
  const clock = new ManualTime()
  let closed = 0
  const run = toastCountdown(clock, 4000, () => closed++)
  const hover = run()
  expect(run()).toBe(hover)
  clock.advance(1250)
  hover?.()
  clock.advance(90_000)
  const focus = run()
  hover?.()
  clock.advance(1750)
  focus?.()
  clock.advance(80_000)
  run()
  clock.advance(999)
  expect(closed).toBe(0)
  clock.advance(1)
  expect(closed).toBe(1)
  run()
  clock.advance(10_000)
  expect(closed).toBe(1)
})

test('a message removed from the stack releases its scheduled dismissal', () => {
  const clock = new ManualTime()
  const close = toastCountdown(clock, 4000, () => {
    throw new Error('dismissed twice')
  })
  const stop = close()
  stop?.()
  clock.advance(4001)
})
