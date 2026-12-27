import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { FedDirectorySearch } from '../../components/fed_directory'
import { PrivacyChoices } from '../../components/friends'
import { LetterAddress } from '../../components/remote_profile'
import { AccountProvider } from '../client/react'
import { flush } from '../clock'
import { connections } from '../fed/connections'
import { directoryHost, inviteArgs, remotePicture, viaHome } from '../fed/lookup'
import { parsePrivacy } from '../friends'
import { parseInviteAt } from '../invite'
import { Ended } from '../slices/ctx'
import { testAccount } from './test_account'

const home = 'https://home.test'
const host = 'elsewhere.test:8443'
const status = {
  host,
  name: null,
  reachable: true,
  services: { invites: true, profiles: true },
}

test('only the advertised HTTPS invite service handles a named preview', () => {
  const invite = parseInviteAt('https://' + host + '/invite/club/#password=only-on-click', home)!
  expect(viaHome(invite, status, true, home)).toBe(true)
  expect(viaHome(invite, null, true, home)).toBe(false)
  expect(viaHome(invite, status, false, home)).toBe(false)
  expect(viaHome(invite, { ...status, reachable: false }, true, home)).toBe(false)
  expect(viaHome(invite, { ...status, services: { profiles: true } }, true, home)).toBe(false)
  expect(viaHome(invite, { ...status, host: 'other.test' }, true, home)).toBe(false)
  expect(viaHome({ ...invite, code: 'secret' }, status, true, home)).toBe(false)
  expect(viaHome({ ...invite, origin: 'http://' + host }, status, true, home)).toBe(false)
  expect(inviteArgs(host, 'club', null).headers).toBeUndefined()
  expect(inviteArgs(host, 'club', 'a #+')).toEqual({
    path: { host, server: 'club' },
    headers: { 'X-Invite-Password': 'a%20%23%2B' },
  })
})

test('home previews use this account and discard late answers after a session change', async () => {
  const account = testAccount('alice', home)
  const card = { host, server: { name: 'club' } }
  const calls: unknown[] = []
  account.api.call = (async (_: unknown, args: unknown) => {
    calls.push(args)
    return card
  }) as typeof account.api.call
  const signal = new AbortController().signal
  expect(await account.invites.homePreview(host, 'club', null, signal)).toMatchObject(card)
  expect(calls).toEqual([{ path: { host, server: 'club' }, headers: undefined, signal }])
  const pending = account.invites.homePreview(host, 'club', 'secret', signal)
  account.store.resetSessionCaches()
  expect(await pending.catch((error: unknown) => error instanceof Ended)).toBe(true)
})

test('remote pictures require a small raster response from the home instance', async () => {
  const account = testAccount('alice', home)
  const image = (mime: string, size: number) => {
    account.api.call = (async () =>
      new Response(new Blob([new Uint8Array(size)], { type: mime }))) as typeof account.api.call
    return remotePicture(account, { host, username: 'bob' }, new AbortController().signal)
  }
  expect((await image('image/png', 100))?.size).toBe(100)
  expect(await image('image/svg+xml', 100)).toBeNull()
  expect(await image('image/png', 256 * 1024 + 1)).toBeNull()
})

test('directory accepts another public host and never a URL or the local host', () => {
  const account = testAccount('alice', home)
  expect(directoryHost(account, 'Elsewhere.test:8443')).toBe(host)
  for (const value of [
    'home.test',
    'https://other.test',
    'other.test/invite/club',
    '127.0.0.1',
    'a@other.test',
    'localhost',
  ]) {
    expect(directoryHost(account, value)).toBeNull()
  }
})

test('directory, privacy choice and letter profile follow their own capabilities', async () => {
  const account = testAccount('alice', home)
  const initial = account.store.getInitialState()
  Object.assign(initial, {
    instance: { host: 'home.test', fed: { majors: [1], features: ['directory', 'profiles'] } },
    settings: {
      ...initial.settings,
      fed: true,
      fed_directory: true,
      fed_profiles: true,
      server_search: true,
    },
    privacy: parsePrivacy({ profile_remote: 'nobody' }),
  })
  const render = () =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <FedDirectorySearch />
        <PrivacyChoices />
        <LetterAddress address={'bob@' + host} />
      </AccountProvider>
    )
  const before = render()
  expect(before).toContain('Search public servers')
  expect(before).toContain('Profile on other instances')
  expect(before).toContain('Nobody')
  account.api.call = (async () => status) as typeof account.api.call
  const stop = connections(account)
    .host(host)
    .subscribe(() => {})
  await flush()
  stop()
  const after = render()
  expect(after).toContain('View remote profile')
  const empty = { count: 0, more: false, items: [] }
  initial.accountRules = {
    session: account.lifetime.sessionMark(),
    username: 'alice',
    value: {
      label: null,
      message: null,
      values: { letters_remote: 'off' },
      restricted: ['letters_remote'],
      listed: empty,
      auto_join: empty,
      unenforceable: [],
      rev: 1,
    },
  }
  expect(render()).not.toContain('View remote profile')
  expect(render()).toContain('Profile on other instances')
  initial.accountRules = null
  Object.assign(initial, {
    instance: { host: 'home.test', fed: { majors: [1], features: ['profiles'] } },
  })
  expect(render()).not.toContain('Search public servers')
  expect(render()).toContain('View remote profile')
  Object.assign(initial, { settings: { ...initial.settings, fed: false } })
  const disabled = render()
  expect(disabled).not.toContain('Search public servers')
  expect(disabled).not.toContain('Profile on other instances')
  expect(disabled).not.toContain('View remote profile')
})
