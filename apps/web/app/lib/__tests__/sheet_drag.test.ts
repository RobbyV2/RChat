import { expect, test } from 'bun:test'
import { pullSheet, releaseSheet, startSheetDrag } from '../sheet_drag'

const point = (clientY: number, clientX = 60) => ({ clientX, clientY })
const start = startSheetDrag(point(100), 0)

test('a tap, horizontal swipe or upward scroll cannot close the sheet', () => {
  expect(pullSheet(start, point(108, 65), 50)).toBe(start)
  expect(releaseSheet(start, 300, 500)).toBe(false)
  expect(pullSheet(start, point(140, 150), 100)).toBeNull()
  expect(pullSheet(start, point(50), 100)).toBeNull()
})

test('holding the handle before pulling keeps the entire drag available', () => {
  const drag = pullSheet(start, point(200), 2000)!
  expect(drag.distance).toBe(100)
  expect(releaseSheet(drag, 700, 2600)).toBe(true)
  const reverse = pullSheet(drag, point(125), 2300)!
  expect(releaseSheet(reverse, 700, 2400)).toBe(false)
  expect(pullSheet(reverse, point(10), 2500)?.distance).toBe(0)
})

test('a short sheet takes a shorter pull, and a quick downward flick works on tall sheets', () => {
  const slow = pullSheet(start, point(160), 300)!
  expect(releaseSheet(slow, 200, 300)).toBe(true)
  expect(releaseSheet(slow, 600, 300)).toBe(false)
  const fast = pullSheet(start, point(160), 80)!
  expect(releaseSheet(fast, 600, 90)).toBe(true)
  expect(releaseSheet(fast, 600, 250)).toBe(false)
  expect(releaseSheet(pullSheet(start, point(125), 20)!, 600, 30)).toBe(false)
})
