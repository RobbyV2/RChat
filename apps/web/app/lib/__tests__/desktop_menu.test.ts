import { expect, test } from 'bun:test'
import { shellOf, watchMenuSections, type Invoke } from '../platform/desktop'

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
  const delivered = Promise.withResolvers<void>()
  const stop = watchMenuSections(section => {
    shown.push(section)
    if (section === 'information') delivered.resolve()
  }, async (event, receive) => {
    expect(event).toBe('menu-section')
    signal = receive
    return () => { closed = true }
  }, async <T>(command: string) => {
    expect(command).toBe('take_menu_section')
    return choices.shift() as T
  })
  await Promise.resolve()
  signal({ section: 'privacy' })
  signal('desktop')
  signal()
  await delivered.promise
  stop()
  await Promise.resolve()
  expect(shown).toEqual(['desktop', 'sync', 'information'])
  expect(closed).toBe(true)
})
