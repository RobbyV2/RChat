import { expect, test } from 'bun:test'
import { ManualTime } from '../clock'
import {
  createStyle,
  EARLY_STYLE,
  initialStyle,
  STYLE_INSTANCE_KEY,
  STYLE_KEY,
  STYLE_OPTIONS_KEY,
} from '../fx/style'
import type { DeviceStore } from '../platform/device_store'

function rig() {
  const clock = new ManualTime(new Date(2026, 3, 1, 23, 59).getTime())
  const data = new Map<string, string>()
  const root: DOMStringMap = {}
  const watches = new Map<string, () => void>()
  const store: DeviceStore = {
    read: key => data.get(key) ?? null,
    write(key, value) {
      if (value === null) data.delete(key)
      else data.set(key, value)
      return true
    },
    watch(key, cb) {
      watches.set(key, cb)
      return () => {
        watches.delete(key)
      }
    },
  }
  const style = createStyle(root, store, clock, () => {})
  return { clock, data, style, store, root, watches }
}

test('April 1 waits for a cached or live switch and expires at local midnight', () => {
  const { clock, root, store, style, data } = rig()
  initialStyle(root, store, new Date(clock.now()))
  expect(root.style).toBe('standard')
  style.sync(true)
  expect(root.style).toBe('vintage')
  expect(style.read().occasion).toBe('today')
  expect(data.has(STYLE_KEY)).toBe(false)
  const reloaded: DOMStringMap = {}
  initialStyle(reloaded, store, new Date(clock.now()))
  expect(reloaded).toEqual(root)
  style.sync(false)
  expect(root.style).toBe('standard')
  style.sync(true)
  clock.advance(60_000)
  style.sync(true)
  expect(root.style).toBe('standard')
  style.sync(null)
  expect(data.get(STYLE_INSTANCE_KEY)).toBe('on')
})

test('Keep, cancellation, timer expiry and a change in another tab are mutually exclusive', () => {
  const { clock, style, data, root, watches } = rig()
  const before = style.shared()
  expect(style.minute()).toBe(true)
  expect(style.minute()).toBe(false)
  expect(root.style).toBe('vintage')
  expect(style.shared()).toEqual(before)
  clock.advance(60_000)
  expect(root.style).toBe('standard')
  style.minute()
  style.stop()
  expect(clock.pending).toBe(0)
  expect(data.has(STYLE_KEY)).toBe(false)
  style.minute()
  style.choose('vintage')
  expect(clock.pending).toBe(0)
  expect(data.get(STYLE_KEY)).toBe('vintage')
  style.choose('standard')
  style.minute()
  watches.get(STYLE_KEY)?.()
  expect(clock.pending).toBe(0)
  expect(root.style).toBe('standard')
  style.minute()
  style.dispose()
  expect(watches.size).toBe(0)
  expect(root.style).toBe('standard')
  expect(clock.pending).toBe(0)
})

test('Turn it off persists just the device preference, and imports only use known fields', () => {
  const { style, data, root, watches } = rig()
  style.sync(true)
  style.change('aprilFools', false)
  expect(root.style).toBe('standard')
  expect(data.has(STYLE_KEY)).toBe(false)
  style.importShared({
    style: 'vintage',
    options: { v: 1, dither: false, cursors: false, pixelEverywhere: 'true', birthday: '04-01' },
  })
  expect(root).toEqual({ style: 'vintage', vtCursors: 'off', vtDither: 'off', vtPixel: 'off' })
  expect(style.shared().options).not.toHaveProperty('birthday')
  data.set(STYLE_OPTIONS_KEY, '{')
  watches.get(STYLE_OPTIONS_KEY)?.()
  expect(root.vtDither).toBe('on')
})

test('the script that runs before the first paint decides as the controller does', () => {
  const dates = [new Date(2026, 3, 1, 12), new Date(2026, 3, 2, 0), new Date(2026, 11, 25)]
  const styles = [null, 'vintage', 'standard', 'other']
  const options = [
    null,
    '',
    'not json',
    '[]',
    '{"v":2,"aprilFools":false}',
    '{"v":1}',
    '{"v":1,"aprilFools":false}',
    '{"v":1,"dither":false,"cursors":false,"pixelEverywhere":true}',
    `{"v":1,"pad":"${'x'.repeat(1100)}","dither":false}`,
  ]
  const run = new Function('localStorage', 'document', 'Date', EARLY_STYLE)
  let cases = 0
  for (const now of dates)
    for (const style of styles)
      for (const opts of options)
        for (const instance of [null, 'on', 'off']) {
          const data = new Map<string, string>()
          if (style !== null) data.set(STYLE_KEY, style)
          if (opts !== null) data.set(STYLE_OPTIONS_KEY, opts)
          if (instance !== null) data.set(STYLE_INSTANCE_KEY, instance)
          const expected: DOMStringMap = {}
          initialStyle(expected, { read: key => data.get(key) ?? null, write: () => true }, now)
          const dataset: DOMStringMap = {}
          const Fixed = function () {
            return now
          }
          run(
            { getItem: (key: string) => data.get(key) ?? null },
            { documentElement: { dataset } },
            Fixed
          )
          expect([now.getTime(), style, opts, instance, dataset]).toEqual([
            now.getTime(),
            style,
            opts,
            instance,
            expected,
          ])
          cases++
        }
  expect(cases).toBe(324)
})
