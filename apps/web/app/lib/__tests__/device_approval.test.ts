import { expect, test } from 'bun:test'
import { confirmDevice, decision, typedDeviceCode } from '../identity/device'
import type { DeviceReview } from '../api/gen'
import { settingsActions } from '../actions/settings'
import { sectionFor } from '../settings_sections'

test('only typed or pasted device codes are normalized', () => {
  expect(typedDeviceCode(' wdjb mjht ')).toBe('WDJB-MJHT')
  expect(typedDeviceCode('WDJB-MJHT')).toBe('WDJB-MJHT')
  for (const bad of [
    '',
    '12345678',
    'WDJB-MJH',
    'WDJB-MJHTZ',
    'WDJB-MJHA',
    '/WDJB-MJHT',
    'https://chat.test/device/?user_code=WDJB-MJHT',
    '#WDJB-MJHT',
  ])
    expect(typedDeviceCode(bad)).toBeNull()
})

test('RChat always asks for fresh proof and registered applications ask for strong access', () => {
  expect(confirmDevice({ application: null } as DeviceReview, ['session'])).toBe(true)
  const review = { application: { id: 'client' } } as DeviceReview
  expect(confirmDevice(review, ['openid', 'profile'])).toBe(false)
  expect(confirmDevice(review, ['openid', 'dms.read'])).toBe(true)
})

test('declining drops every choice, and unticked access drops its server and webhook', () => {
  const chosen = {
    scopes: ['openid', 'profile', 'servers', 'webhook.incoming'],
    servers: ['lobby'],
    webhook: { server: 'lobby', channel: 4 },
  }
  expect(decision(chosen, false, { password: 'private' })).toEqual({ approve: false })
  expect(decision(chosen, true)).toEqual({ approve: true, ...chosen })
  const scopes = ['openid', 'profile']
  expect(decision({ ...chosen, scopes }, true)).toEqual({ approve: true, scopes })
})

test('the palette opens device approval in Security with no code in its action arguments', () => {
  const action = settingsActions.find(a => a.id === 'devices.approve_sign_in')
  expect(action?.secret).toBe(true)
  expect(sectionFor(null, 'approve_device_sign_in', ['profile', 'security'])).toBe('security')
})
