import { expect, test } from 'bun:test'
import { createRef } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import { UserRound } from 'lucide-react'
import SettingsMenu from '../../components/settings_menu'
import { SettingsSearch, settingsPanesFit, type PageSection } from '../../components/settings_page'
import { AccountProvider } from '../client/react'
import { Secret } from '../secret'
import { settingsRows, type SettingsSection } from '../settings_sections'
import type { RChatState } from '../store_types'
import { testAccount } from './test_account'

test('settings split only when the actual dialog fits navigation and a readable form', () => {
  // The 768px fixture has a 704px panel. Doubling text leaves just 22rem.
  for (const [width, rem, split] of [
    [320, 16, false],
    [320, 32, false],
    [360, 16, false],
    [360, 32, false],
    [704, 16, true],
    [704, 32, false],
    [1120, 16, true],
    [1120, 24, true],
    [1120, 32, false],
    [44 * 18.5 - 1, 18.5, false],
    [44 * 18.5, 18.5, true],
  ] as const) {
    expect(settingsPanesFit(width, rem)).toBe(split)
  }
})

function search(query: string, letters: boolean) {
  const section: PageSection = {
    id: 'profile',
    label: 'Profile',
    icon: UserRound,
    rows: settingsRows('profile', { signedIn: true, desktop: false, letters }),
    render: () => null,
  }
  return renderToStaticMarkup(
    <SettingsSearch
      sections={[section]}
      query={query}
      setQuery={() => {}}
      onPick={() => {}}
      field={createRef<HTMLInputElement>()}
    />
  )
}

test('the combobox links the selected match and gives a way out of an empty search', () => {
  for (const query of ['mail', 'compose', 'new letter']) {
    const html = search(query, true)
    const selected = /aria-activedescendant="([^"]+)"/.exec(html)?.[1]
    expect(selected).toBeTruthy()
    expect(html).toContain(`id="${selected}" role="option" tabindex="-1" aria-selected="true"`)
    expect(html).toContain('>Letters<')
    expect(html).toContain('Enter to open a setting')
  }
  const missing = search('compose', false)
  expect(missing).toContain('No settings found')
  expect(missing).toContain('Try another search')
  expect(missing).toContain('aria-expanded="false"')
  expect(missing).not.toContain('aria-activedescendant')
  expect(missing).not.toContain('role="listbox"')
  expect(missing).not.toContain('Letters')
})

function menu(section: SettingsSection, patch: Partial<RChatState> = {}) {
  const account = testAccount('alice')
  account.store.setState({
    activeDialog: { kind: 'settings', section },
    guest: false,
    token: Secret.of('test'),
    settings: { ...account.store.getState().settings, p2p: false },
    ...patch,
  })
  Object.assign(account.store.getInitialState(), account.store.getState())
  return renderToStaticMarkup(
    <AccountProvider session={account}>
      <SettingsMenu />
    </AccountProvider>
  )
}

const guest = { me: null, token: null, guest: true }

test('the Letters shortcut, outline and actions follow the same live account restrictions', () => {
  const markers = [
    '>Letters<',
    'row-user_letters',
    'data-settings-part="user_letters"',
    'Open Letters',
    'New letter',
  ]
  const profile = menu('profile')
  for (const marker of markers) expect(profile).toContain(marker)
  expect(profile).toContain('aria-label="Account options"')
  expect(profile).toContain('>Sessions<')
  const empty = { count: 0, items: [], more: false }
  const accountRules = {
    username: 'alice',
    session: new AbortController().signal,
    value: {
      rev: 1,
      label: null,
      message: null,
      values: { letters: false },
      restricted: [],
      unenforceable: [],
      listed: empty,
      auto_join: empty,
    },
  }
  for (const patch of [
    guest,
    { streamer: true },
    { authExpired: true },
    { signedOut: true },
    { accountRules },
  ]) {
    const restricted = menu('profile', patch)
    for (const marker of markers) expect(restricted).not.toContain(marker)
  }
  expect(menu('profile', guest)).not.toContain('>Sessions<')
})

test('privacy points to audience controls only for an account with the social settings page', () => {
  expect(menu('privacy')).toContain('Post audience and discovery')
  expect(menu('privacy', { authExpired: true })).not.toContain('Post audience and discovery')
  expect(menu('privacy', guest)).not.toContain('Post audience and discovery')
})

test('the palette guide and history honor guest access and have separate searchable anchors', () => {
  const member = menu('palette')
  const visitor = menu('palette', guest)
  for (const html of [member, visitor]) {
    for (const id of ['user_palette', 'user_palette_index', 'user_palette_history']) {
      expect(html).toContain(`id="row-${id}"`)
      expect(html).toContain(`data-settings-part="${id}"`)
    }
    expect(html).toContain('Open command palette')
    expect(html).toContain('Start a palette search')
    expect(html).toContain('No recent commands')
  }
  expect(member).toContain('Clear request history')
  expect(member).toContain('>API<')
  expect(visitor).not.toContain('Clear request history')
  expect(visitor).not.toContain('>API<')
  expect(visitor).not.toContain('>Full<')
})
