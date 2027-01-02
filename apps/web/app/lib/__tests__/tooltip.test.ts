import { expect, test } from 'bun:test'
import { listenForTooltips } from '../tooltip'
import { own } from './helpers/fixture'
import { testClock } from './helpers/test_clock'

function install(key: string, value: unknown) {
  own(Object.getOwnPropertyDescriptor(globalThis, key), previous => {
    if (previous) Object.defineProperty(globalThis, key, previous)
    else Reflect.deleteProperty(globalThis, key)
  })
  Object.defineProperty(globalThis, key, { value, configurable: true })
}

function host(hover: boolean) {
  const clock = testClock()
  const fine = Object.assign(new EventTarget(), { matches: hover })
  const seen: boolean[] = []
  let disconnects = 0
  let lookups = 0
  let layouts = 0
  class Observer {
    observe() {}
    disconnect() {
      disconnects++
    }
  }
  class Trigger extends EventTarget {
    defaultView = Object.assign(new EventTarget(), { matchMedia: () => fine })
    isConnected = true
    hasTip = true
    disabled = false
    top = 0
    getBoundingClientRect = () => {
      layouts++
      return { left: 0, top: this.top }
    }
    getClientRects = () => {
      layouts++
      return [{}]
    }
    matches = (selector: string) => selector === ':focus-visible'
    hasAttribute = (name: string) => name === 'data-tooltip' && this.hasTip
    closest(selector: string) {
      lookups++
      return selector === '[data-tooltip]' && this.hasTip ? this : null
    }
  }
  install('Element', Trigger)
  install('getComputedStyle', () => ({ visibility: 'visible' }))
  install('ResizeObserver', Observer)
  install('MutationObserver', Observer)
  const trigger = new Trigger()
  const stop = own(
    listenForTooltips(trigger as unknown as Document, el => seen.push(!!el)),
    stop => stop()
  )
  const fire = (type: string, data = {}) =>
    trigger.dispatchEvent(Object.assign(new Event(type), data))
  return { clock, trigger, fine, seen, fire, stop, work: () => ({ disconnects, lookups, layouts }) }
}

test('keyboard focus opens a hint without a mouse, while a tap does not', () => {
  const { clock, seen, fire } = host(false)
  fire('pointerover', { pointerType: 'touch' })
  fire('pointerdown', { pointerType: 'touch' })
  fire('focusin')
  fire('focusout')
  expect(seen).toEqual([])
  fire('keydown', { key: 'Tab' })
  fire('focusin')
  expect(seen).toEqual([true])
  expect(clock.pending).toBe(0)
  fire('keydown', { key: 'Escape' })
  expect(seen).toEqual([true, false])
  fire('focusout')
  fire('focusin')
  expect(seen).toEqual([true, false])
  fire('focusout')
  fire('keydown', { key: 'Tab' })
  fire('focusin')
  fire('focusout')
  expect(seen).toEqual([true, false, true, false])
})

test('scroll cancels a hover, and a closed hint does no further DOM work during scrolling', () => {
  const { clock, seen, fire, work, stop } = host(true)
  fire('pointerover', { pointerType: 'mouse' })
  expect(clock.pending).toBe(1)
  expect(work().layouts).toBe(0)
  fire('scroll')
  expect(clock.pending).toBe(0)
  expect(seen).toEqual([])
  fire('focusin')
  fire('wheel')
  expect(seen).toEqual([true, false])
  const afterClose = work()
  expect(afterClose.disconnects).toBe(2)
  for (let i = 0; i < 100; i++) {
    fire('wheel')
    fire('scroll')
  }
  stop()
  fire('focusin')
  expect(work()).toEqual(afterClose)
  expect(seen).toEqual([true, false])
})

test('a queued focus scroll leaves the keyboard hint open until the row moves', () => {
  const { trigger, seen, fire } = host(false)
  fire('keydown', { key: 'Tab' })
  trigger.top = 40
  fire('focusin')
  fire('scroll')
  expect(seen).toEqual([true])
  trigger.top = 39
  fire('scroll')
  expect(seen).toEqual([true, false])
})

test('hover can explain a disabled control and rechecks the hint at display time', () => {
  const { clock, trigger, fire, seen } = host(true)
  trigger.disabled = true
  fire('pointerover', { pointerType: 'mouse' })
  trigger.hasTip = false
  clock.advance(400)
  expect(seen).toEqual([])
  trigger.hasTip = true
  fire('pointerover', { pointerType: 'mouse' })
  expect(seen).toEqual([])
  clock.advance(400)
  expect(seen).toEqual([true])
  fire('pointerdown', { pointerType: 'touch' })
  expect(seen).toEqual([true, false])
})

test('a pointing device change cancels mouse hover but leaves keyboard focus alone', () => {
  const { clock, fine, fire, seen } = host(true)
  fire('pointerover', { pointerType: 'mouse' })
  fine.matches = false
  fine.dispatchEvent(new Event('change'))
  expect(clock.pending).toBe(0)
  fire('pointerover', { pointerType: 'mouse' })
  expect(clock.pending).toBe(0)
  fire('focusin')
  fine.matches = true
  fine.dispatchEvent(new Event('change'))
  expect(seen).toEqual([true])
})
