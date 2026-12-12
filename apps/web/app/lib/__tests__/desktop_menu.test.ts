import { expect, test } from 'bun:test'
import {
  shellOf,
  watchMenuSections,
  watchTray,
  type Invoke,
  type TrayPreferences,
} from '../platform/desktop'

test('the title bar sends only a nonnegative popup anchor', async () => {
  const calls: unknown[] = []
  const invoke: Invoke = async <T>(cmd: string, args?: unknown) => {
    calls.push([cmd, args])
    return undefined as T
  }
  await shellOf(invoke).appMenu({ left: -1.5, bottom: 31.8 })
  expect(calls).toEqual([['app_menu', { x: 0, y: 32 }]])
})

test('cold startup and menu signals drain native choices, never event instructions', async () => {
  const shown: string[] = []
  const choices = ['desktop', 'https://example.com', 'sync', 'information']
  let signal: (data?: unknown) => void = () => {}
  let closed = false
  const stop = watchMenuSections(
    section => {
      shown.push(section)
    },
    async (event, receive) => {
      expect(event).toBe('menu-section')
      signal = receive
      return () => {
        closed = true
      }
    },
    async <T>(command: string) => {
      expect(command).toBe('take_menu_section')
      return choices.shift() as T
    }
  )
  await Promise.resolve()
  await Promise.resolve()
  signal({ section: 'privacy' })
  await Promise.resolve()
  signal('desktop')
  await Promise.resolve()
  signal()
  await Promise.resolve()
  stop()
  await Promise.resolve()
  expect(shown).toEqual(['desktop', 'sync', 'information'])
  expect(closed).toBe(true)
})

test('a burst of tray changes supersedes a slow read and starts just one more', async () => {
  const slow = Promise.withResolvers<unknown>()
  let reads = 0
  let signal: (data?: unknown) => void = () => {}
  const seen: TrayPreferences[] = []
  const stopped: unknown[] = []
  const stop = watchTray(
    next => seen.push(next),
    e => stopped.push(e),
    async (event, receive) => {
      expect(event).toBe('shell-settings')
      signal = receive
      return () => {}
    },
    () => (++reads === 1 ? slow.promise : Promise.resolve({ available: true, muted: true }))
  )
  await Promise.resolve()
  for (let i = 0; i < 100; i++) signal({ available: false, muted: false })
  expect(reads).toBe(1)
  slow.resolve({ available: true, muted: false })
  await slow.promise
  await Promise.resolve()
  stop()
  signal()
  expect(stopped).toEqual([])
  expect(reads).toBe(2)
  expect(seen).toEqual([{ available: true, muted: true }])
})

test('closing before registration completes cancels the initial read and releases once', async () => {
  const pending = Promise.withResolvers<() => void>()
  let reads = 0
  let released = 0
  const stop = watchTray(
    () => {},
    () => {},
    () => pending.promise,
    async () => ++reads
  )
  stop()
  stop()
  pending.resolve(() => {
    released++
  })
  await pending.promise
  expect(reads).toBe(0)
  expect(released).toBe(1)
})

test('failure to subscribe is visible and cannot fall back to stale tray preferences', async () => {
  const errors: unknown[] = []
  const stop = watchTray(
    () => {},
    error => errors.push(error),
    () => Promise.reject('Unavailable')
  )
  await Promise.resolve()
  stop()
  expect(errors).toEqual(['Unavailable'])
})
