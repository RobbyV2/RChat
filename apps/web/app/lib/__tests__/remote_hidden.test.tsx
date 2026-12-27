import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { RoomHides, localTarget } from '../../components/remote/hidden'
import { AccountProvider } from '../client/react'
import { testAccount } from './test_account'

test('copy administration is private to the signed-in site administrator', () => {
  const account = testAccount('operator')
  const state = account.store.getInitialState()
  const render = () =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <RoomHides />
      </AccountProvider>
    )
  Object.assign(state, {
    me: { ...state.me, is_site_admin: true },
    settings: { ...state.settings, fed_servers_hold: 'off' },
    guest: false,
    signedOut: false,
    authExpired: false,
  })
  expect(render()).toContain('Manage local copies')
  Object.assign(state, { authExpired: true })
  expect(render()).toBe('')
  Object.assign(state, { authExpired: false, guest: true })
  expect(render()).toBe('')
  Object.assign(state, { guest: false, me: { ...state.me, is_site_admin: false } })
  expect(render()).toBe('')
})

test('room hides keep the instance authority exact and accept only a message or file reference', () => {
  expect(localTarget('host', 'ROOMS.Example:8443')).toBe('rooms.example:8443')
  expect(localTarget('host', 'rooms.example:443')).toBe('rooms.example')
  expect(localTarget('host', 'https://rooms.example/')).toBeNull()
  expect(localTarget('event', ' 123 ')).toBe('123')
  expect(localTarget('event', 'a'.repeat(43))).toBe('a'.repeat(43))
  expect(localTarget('event', '0')).toBeNull()
  expect(localTarget('file', 'b'.repeat(64))).toBe('b'.repeat(64))
  expect(localTarget('file', 'a b')).toBeNull()
  expect(localTarget('other', '2')).toBeNull()
})
