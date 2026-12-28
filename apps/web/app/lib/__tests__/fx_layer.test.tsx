import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { bindFxLayer, FxLayer } from '../../components/fx/fx_layer'
import { AccentLine, SeasonGlyph } from '../../components/fx/season_glyph'
import { ManualTime } from '../clock'
import type { FxAccount } from '../fx/account'
import type { FxSurface } from '../fx/runtime'
import type { FxTab } from '../fx/tab'
import { activeSeasons } from '../fx/seasons'
import { dayNum } from '../fx/astro'
import { emptyAccent } from '../fx/moments'
import { own } from './helpers/fixture'

function viewport({ empty = false, observers = true, enabled = true } = {}) {
  const clock = new ManualTime()
  const state = { enabled, excluded: false, reads: 0, scans: 0, stops: 0, rains: 0, released: 0 }
  const rect = { width: 400, height: 300, top: 0, left: 0, right: 400, bottom: 300 }
  const root = Object.assign(new EventTarget(), {
    closest: () => null,
    querySelector() {
      state.scans++
      return state.excluded ? {} : null
    },
  })
  const layer = {
    parentElement: root,
    isConnected: true,
    getBoundingClientRect() {
      state.reads++
      return rect
    },
  }
  const win = new EventTarget()
  const callbacks: ((entries: object[]) => void)[] = []
  class Observer {
    constructor(callback: (entries: object[]) => void) {
      callbacks.push(callback)
    }
    observe() {}
    disconnect() {}
  }
  const globals = {
    window: win,
    document: { activeElement: null },
    innerWidth: 800,
    innerHeight: 600,
    IntersectionObserver: observers ? Observer : undefined,
    ResizeObserver: observers ? Observer : undefined,
  }
  for (const [key, value] of Object.entries(globals)) {
    own(Object.getOwnPropertyDescriptor(globalThis, key), before => {
      if (before) Object.defineProperty(globalThis, key, before)
      else Reflect.deleteProperty(globalThis, key)
    })
    Object.defineProperty(globalThis, key, { value, configurable: true })
  }
  let bounds!: FxSurface['bounds']
  const listeners = new Set<() => void>()
  const tab = {
    clock,
    enabled: () => state.enabled,
    subscribe(fn: () => void) {
      listeners.add(fn)
      return () => listeners.delete(fn)
    },
    mount(_profile: unknown, _place: unknown, surface: FxSurface) {
      bounds = surface.bounds
      return {
        enabled: () => state.enabled,
        stop: () => state.stops++,
        maybeRain: () => state.rains++,
        release: () => state.released++,
      }
    },
  }
  const hosts: (boolean | null)[] = []
  const release = bindFxLayer({
    tab: tab as unknown as FxTab,
    profile: {} as FxAccount,
    place: null,
    area: empty ? 'channel_empty' : 'list',
    empty,
    layer: layer as unknown as HTMLElement,
    ready: host => hosts.push(host?.rain ?? null),
  })!
  return {
    state,
    rect,
    root,
    win,
    hosts,
    listeners,
    bounds,
    clock,
    release,
    notify: () => listeners.forEach(fn => fn()),
    intersect: (fraction: number) =>
      callbacks[0]([
        {
          isIntersecting: fraction > 0,
          intersectionRatio: fraction,
          boundingClientRect: rect,
        },
      ]),
    resize: () => callbacks[1]([{ contentRect: rect }]),
  }
}

test('the list uses observer geometry until playback needs a fresh, clipped origin', () => {
  const v = viewport()
  expect(v.clock.pending).toBe(0)
  expect(v.state.scans).toBe(0)
  v.resize()
  v.intersect(0)
  expect(v.hosts).toEqual([])
  expect(v.bounds()).toBeNull()
  v.intersect(1)
  v.resize()
  v.intersect(1)
  expect(v.hosts).toEqual([false])
  expect(v.listeners.size).toBe(0)
  expect(v.state.stops).toBe(0)
  v.rect.height = 250
  v.resize()
  expect(v.state.stops).toBe(1)
  expect(v.state.reads).toBe(0)
  Object.assign(v.rect, { top: 475, bottom: 725 })
  expect(v.bounds()).toMatchObject({ top: 475, visible: 0.5 })
  v.state.excluded = true
  expect(v.bounds()).toBeNull()
  v.root.dispatchEvent(new Event('scroll'))
  expect(v.state.stops).toBe(2)
  v.intersect(0)
  v.resize()
  v.root.dispatchEvent(new Event('scroll'))
  expect(v.state.stops).toBe(3)
  v.release()
  v.state.excluded = false
  v.intersect(1)
  v.resize()
  expect(v.hosts).toEqual([false, null])
  expect(v.state.reads).toBe(1)
  expect(v.state.released).toBe(1)
})

test('an empty viewport waits only while it qualifies for rain and settings are pending', () => {
  const v = viewport({ empty: true, enabled: false })
  v.intersect(0.59)
  expect(v.listeners.size).toBe(0)
  v.intersect(0.6)
  expect(v.listeners.size).toBe(1)
  v.rect.width = 319
  v.resize()
  expect(v.listeners.size).toBe(0)
  v.rect.width = 320
  v.resize()
  v.notify()
  expect(v.state.rains).toBe(0)
  v.state.enabled = true
  v.notify()
  v.notify()
  v.resize()
  expect(v.state.rains).toBe(1)
  expect(v.listeners.size).toBe(0)
  v.intersect(0)
  expect(v.hosts).toEqual([false, true, false, true, null])
  v.release()
})

test('without observers, coalesce scroll and resize, defer while off and cancel on release', () => {
  const v = viewport({ observers: false, enabled: false })
  expect(v.clock.pending).toBe(0)
  v.state.enabled = true
  v.notify()
  for (let i = 0; i < 100; i++) {
    v.win.dispatchEvent(new Event('scroll'))
    v.win.dispatchEvent(new Event('resize'))
  }
  expect(v.state.reads).toBe(0)
  expect(v.clock.pending).toBe(1)
  v.clock.advance(16)
  expect(v.state.reads).toBe(1)
  expect(v.hosts).toEqual([false])
  v.win.dispatchEvent(new Event('resize'))
  v.release()
  expect(v.clock.pending).toBe(0)
  expect(v.listeners.size).toBe(0)
  expect(v.hosts).toEqual([false, null])
})

test('a layer is an inert sibling, has no canvas on the server and retains empty state text', () => {
  const html = renderToStaticMarkup(
    <FxLayer area="no_view" place={null} empty>
      <p>Select a conversation</p>
      <SeasonGlyph />
    </FxLayer>
  )
  expect(html).toContain('data-fx-area="no_view"')
  expect(html).toContain('Select a conversation')
  expect(html.indexOf('data-fx-layer')).toBeGreaterThan(html.indexOf('</p>'))
  expect(html).toContain('pointer-events-none')
  expect(html).toContain('role="presentation"')
  expect(html).toContain('aria-hidden="true"')
  expect(html).not.toContain('<canvas')
  expect(html).not.toContain('<button')
})

test('only a playable accent adds a tab stop and the celebration is named', () => {
  const accent = emptyAccent({
    active: activeSeasons(dayNum(2026, 10, 31), 'north'),
    now: new Date(2026, 9, 31, 12),
    seasonsOn: true,
    momentsOn: true,
  })!
  const button = renderToStaticMarkup(<AccentLine accent={accent} replay={() => {}} />)
  expect(button).toContain('aria-label="Play the Halloween rain"')
  expect(button).toContain('Spooky quiet in here.')
  expect(button).not.toContain('aria-live')
  const still = renderToStaticMarkup(<AccentLine accent={accent} />)
  expect(still).toContain('🎃')
  expect(still).not.toContain('<button')
})
