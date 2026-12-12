import { expect, test } from 'bun:test'
import { loginChoice, removalFor } from '../desktop_choices'

test('turning off the last login choice removes login and the next opt-in opens the app', () => {
  const server = { on: true, hidden: true, client: false, server: true }
  const off = loginChoice(server, true, 'server', false)
  expect(off).toEqual({ ...server, on: false, server: false })
  expect(loginChoice(off, true, 'on', true)).toEqual({ ...off, on: true, client: true })
  expect(loginChoice(server, false, 'on', true)).toEqual({ ...off, on: true, client: true })
})

test('removing the app from a combined login leaves the server running', () => {
  const both = { on: true, hidden: false, client: true, server: true }
  expect(loginChoice(both, true, 'client', false)).toEqual({ ...both, client: false })
  expect(loginChoice(both, true, 'server', false)).toEqual({ ...both, server: false })
  expect(loginChoice(both, true, 'on', false)).toEqual({ ...both, on: false })
})

test('removal only locates directly installed apps and defers managed copies to their owner', () => {
  expect(removalFor('nsis')).toEqual(removalFor('msi'))
  expect(removalFor('appimage').action).toBe('Show AppImage')
  expect(removalFor('mac').action).toBe('Show in Finder')
  expect(removalFor('scoop').line).toContain('scoop uninstall')
  for (const source of ['scoop', 'package', 'other'] as const)
    expect(removalFor(source).action).toBeUndefined()
})
