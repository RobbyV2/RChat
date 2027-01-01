import { expect, test } from 'bun:test'
import { longPress } from '../../components/context_menu'
import { HOLD_MS } from '../long_press'
import { actionElement } from '../masked_reveal'
import { own } from './helpers/fixture'
import { testClock } from './helpers/test_clock'

function surface() {
  const clock = testClock()
  const win = new EventTarget()
  for (const [name, value] of Object.entries({ window: win, document: new EventTarget() })) {
    own(Object.getOwnPropertyDescriptor(globalThis, name), previous => {
      if (previous) Object.defineProperty(globalThis, name, previous)
      else Reflect.deleteProperty(globalThis, name)
    })
    Object.defineProperty(globalThis, name, { configurable: true, value })
  }
  own(win, w => {
    w.dispatchEvent(new Event('blur'))
    w.dispatchEvent(new Event('keydown'))
  })
  const seen: unknown[] = []
  const row = (draggable = false) => {
    const changes: string[] = []
    const element = {
      isConnected: true,
      setAttribute: (name: string) => changes.push('set ' + name),
      removeAttribute: (name: string) => changes.push('remove ' + name),
    }
    const props = longPress(
      (x, y) => seen.push([actionElement(), x, y]),
      draggable ? { group: 'row', key: 'item', onDrop: () => {} } : undefined
    )
    const point = { identifier: 19, clientX: 37, clientY: 51 }
    const start = () => {
      const nativeEvent = Object.assign(new Event('touchstart'), { touches: [point] })
      win.dispatchEvent(nativeEvent)
      props.onTouchStart({ nativeEvent, currentTarget: element, touches: [point] } as never)
    }
    const end = () => {
      props.onTouchEnd({ nativeEvent: new Event('touchend'), changedTouches: [point] } as never)
    }
    return { start, end, changes, element, props }
  }
  return { row, seen, clock, win }
}

test('a new touch leaves a previously released row alone', () => {
  const { row, clock, seen } = surface()
  const previous = row()
  previous.start()
  previous.end()
  const changes = [...previous.changes]
  previous.element.isConnected = false
  const next = row()
  next.start()
  clock.advance(HOLD_MS)
  next.end()
  expect(seen).toEqual([[next.element, 37, 51]])
  expect(previous.changes).toEqual(changes)
  expect(clock.pending).toBe(0)
})

test('a row removed during a hold cannot open its menu', () => {
  const { row, clock, seen } = surface()
  const first = row()
  first.start()
  first.element.isConnected = false
  clock.advance(HOLD_MS)
  expect(seen).toEqual([])
  expect(clock.pending).toBe(0)
})

test('releasing a lifted row opens only its menu and a key restores normal clicks', () => {
  const { row, clock, seen, win } = surface()
  const item = row(true)
  item.start()
  clock.advance(HOLD_MS)
  expect(seen).toEqual([])
  item.end()
  expect(seen).toEqual([[item.element, 37, 51]])
  const click = () => win.dispatchEvent(new Event('click', { cancelable: true }))
  expect(click()).toBe(false)
  win.dispatchEvent(new Event('keydown'))
  expect(click()).toBe(true)
})

test('a second finger outside the row releases its timers immediately', () => {
  const { row, clock, seen, win } = surface()
  const item = row()
  item.start()
  win.dispatchEvent(Object.assign(new Event('touchstart'), { touches: [{}, {}] }))
  expect(clock.pending).toBe(0)
  clock.advance(HOLD_MS)
  item.end()
  expect(seen).toEqual([])
})

test('an intervening event keeps the right click with the child row', () => {
  const { row, seen } = surface()
  const item = row()
  const parent = row()
  const event = () => ({
    currentTarget: item.element,
    nativeEvent: new Event('contextmenu'),
    clientX: 30,
    clientY: 70,
    preventDefault() {},
  })
  const first = event()
  item.props.onContextMenu(first as never)
  item.props.onContextMenu(event() as never)
  parent.props.onContextMenu({ ...first, currentTarget: parent.element } as never)
  expect(seen).toEqual([
    [item.element, 30, 70],
    [item.element, 30, 70],
  ])
})
