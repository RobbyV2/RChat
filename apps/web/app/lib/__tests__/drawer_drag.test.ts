import { expect, test } from 'bun:test'
import { drawerDrag, releaseDrawer, startDrawerDrag, startsInDrawerArea } from '../drawer_drag'

const both = { left: true, right: true }
const start = { x: 160, y: 60, time: 0 }

test('system back and the safe area keep the edges', () => {
  expect(startsInDrawerArea(31, 390, false, 0, 0)).toBe(false)
  expect(startsInDrawerArea(24, 390, true, 0, 0)).toBe(true)
  expect(startsInDrawerArea(24, 390, true, 46, 0)).toBe(false)
  expect(startsInDrawerArea(352, 390, false, 0, 48)).toBe(false)
})

test('taps, diagonal drags and missing members leave the page alone', () => {
  const pending = startDrawerDrag(start, null)
  expect(drawerDrag(pending, { x: 164, y: 65, time: 40 }, both)).toBe(pending)
  expect(drawerDrag(pending, { x: 190, y: 80, time: 60 }, both)).toBeNull()
  expect(drawerDrag(pending, { x: 100, y: 60, time: 90 }, { left: true, right: false })).toBeNull()
  expect(drawerDrag(startDrawerDrag(start, 'left'), { x: 195, y: 60, time: 90 }, both)).toBeNull()
})

test('the release distance is relative to the drawer and follows the platform', () => {
  const drag = drawerDrag(startDrawerDrag(start, null), { x: 240, y: 65, time: 250 }, both)!
  expect(drag.side).toBe('left')
  expect(drag.distance).toBe(80)
  expect(releaseDrawer(drag, 200, false, 260)).toBe('left')
  expect(releaseDrawer(drag, 200, true, 260)).toBeNull()
  expect(releaseDrawer(drag, 160, true, 260)).toBe('left')
})

test('a recent fling finishes a short drag, and pausing before release cancels its speed', () => {
  const right = drawerDrag(startDrawerDrag(start, null), { x: 100, y: 64, time: 80 }, both)!
  expect(right.side).toBe('right')
  expect(releaseDrawer(right, 300, false, 80)).toBe('right')
  expect(releaseDrawer(right, 300, false, 240)).toBeNull()
  const close = drawerDrag(startDrawerDrag(start, 'right'), { x: 208, y: 64, time: 80 }, both)!
  expect(releaseDrawer(close, 300, true, 80)).toBeNull()
  expect(releaseDrawer(close, 300, true, 240)).toBe('right')
})

test('reversing direction keeps the same panel and can undo a nearly finished swipe', () => {
  const crossed = drawerDrag(startDrawerDrag(start, 'left'), { x: 5, y: 60, time: 360 }, both)!
  const reversed = drawerDrag(crossed, { x: 35, y: 60, time: 380 }, both)!
  expect(reversed.distance).toBe(125)
  expect(releaseDrawer(reversed, 200, false, 385)).toBe('left')
  const pastStart = drawerDrag(reversed, { x: 170, y: 62, time: 520 }, both)!
  expect(pastStart.side).toBe('left')
  expect(pastStart.distance).toBe(0)
  expect(releaseDrawer(pastStart, 200, false, 550)).toBe('left')
})
