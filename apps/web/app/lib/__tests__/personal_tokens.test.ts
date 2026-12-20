import { expect, test } from 'bun:test'
import { parseOpenApi } from '../openapi'
import { chooseScope, expiryOf, operationPreset, tokenDraft } from '../personal_tokens'

const operation = (permissions: unknown) =>
  parseOpenApi({
    paths: { '/api/v1/messages/{id}': { patch: { 'x-rchat-scope': permissions } } },
  })[0]

test('console chooses an applicable permission and leaves out application-only and staff routes', () => {
  expect(operationPreset(operation({ default: 'never' }))).toBeNull()
  expect(operationPreset(operation({ default: { permissions: ['admin'] } }))).toBeNull()
  expect(
    operationPreset(operation({ default: { permissions: ['messages.read', 'encrypted.read'] } }))
  ).toBeNull()
  expect(
    operationPreset(
      operation({
        other_channel: { permissions: ['moderation'] },
        own_channel: { permissions: ['messages.send'] },
      })
    )
  ).toEqual({ level: 'write', scopes: ['messages.send', 'servers'] })
  expect(
    operationPreset({ ...operation({ default: { permissions: ['friends'] } }), method: 'GET' })
  ).toEqual({ level: 'read', scopes: ['friends'] })
})

test('token editor starts read only and keeps the required server permission checked', () => {
  expect(tokenDraft(null)).toMatchObject({ level: 'read', register_apps: false, servers: null })
  expect(chooseScope(['friends'], 'messages.read', true)).toEqual([
    'friends',
    'messages.read',
    'servers',
  ])
  expect(chooseScope(['messages.read', 'servers'], 'servers', false)).toEqual([
    'messages.read',
    'servers',
  ])
  expect(chooseScope(['servers'], 'servers', false)).toEqual([])
})

test('tokens accept the available presets and only real future dates in the local timezone', () => {
  const now = new Date(2026, 0, 1).getTime()
  for (const days of [1, 7, 30, 90, 365])
    expect(expiryOf(String(days), '', false, now)).toEqual({ days })
  expect(expiryOf('never', '', false, now)).toBeNull()
  expect(expiryOf('never', '', true, now)).toEqual({ never: true })
  for (const at of ['', '2026-01-01T00:00', '2026-02-30T09:00'])
    expect(expiryOf('date', at, false, now)).toBeNull()
  expect(expiryOf('date', '2026-05-01T12:00', false, now)).toEqual({
    expires_at: new Date(2026, 4, 1, 12).getTime() / 1000,
  })
})
