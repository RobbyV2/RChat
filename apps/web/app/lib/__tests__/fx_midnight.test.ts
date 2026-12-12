import { expect, test } from 'bun:test'
import { ManualTime } from '../clock'
import { midnight } from '../fx/midnight'

function rig() {
  const clock = new ManualTime(new Date(2026, 11, 31, 23, 59, 45, 900).getTime())
  const values: (number | null)[] = []
  let fireworks = 0
  const timer = midnight(
    clock,
    () => values.push(timer.seconds()),
    () => {
      fireworks++
    }
  )
  timer.sync(true)
  return { clock, timer, values, fireworks: () => fireworks }
}

test('one countdown timer follows local second boundaries and stops after midnight', () => {
  const { clock, values, timer, fireworks } = rig()
  expect(timer.seconds()).toBeNull()
  expect(clock.pending).toBe(1)
  clock.advance(4_100)
  expect(timer.seconds()).toBe(10)
  clock.advance(5600)
  timer.sync(true)
  expect(clock.pending).toBe(1)
  clock.advance(4400)
  expect(values).toEqual([10, 9, 8, 7, 6, 5, 4, 3, 2, 1, null])
  expect(fireworks()).toBe(1)
  expect(clock.pending).toBe(0)
  timer.sync(true)
  expect(fireworks()).toBe(1)
})

test('sleep or a hidden page at the boundary cannot replay an unseen midnight', () => {
  const { clock, timer, fireworks } = rig()
  clock.advance(10_000)
  timer.sync(false)
  expect(clock.pending).toBe(0)
  expect(timer.seconds()).toBeNull()
  clock.advance(5000)
  timer.sync(true)
  expect(fireworks()).toBe(0)
  const late = rig()
  late.clock.advance(7000)
  late.clock.set(late.clock.now() + 60_000)
  late.clock.advance(1000)
  expect(late.timer.seconds()).toBeNull()
  expect(late.fireworks()).toBe(0)
})
