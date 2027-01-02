import { expect, test } from 'bun:test'
import { createRef } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import { UserRound } from 'lucide-react'
import SettingsMenu from '../../components/settings_menu'
import { SettingsSearch, settingsPanesFit, type PageSection } from '../../components/settings_page'
import { AccountProvider } from '../client/react'
import { useDisplay } from '../display_store'
import { rowInsetLook } from '../layout'
import { defaultRelays } from '../relays'
import { Secret } from '../secret'
import { settingsRows, type SettingsSection } from '../settings_sections'
import type { RChatState } from '../store_types'
import { me, serverDetail, summary } from './fixtures'
import { own } from './helpers/fixture'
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

test('General separates server selectors and fits custom animations to the pane', () => {
  const html = menu('general', {
    me: me('alice', { servers: [summary('one'), summary('two')] }),
    servers: { one: serverDetail('one'), two: serverDetail('two') },
    anim: { on: true, motion: 'always', style: 'custom', custom: {} },
  })
  const servers = html.split('data-server-status')[1].split('</ul>')[0]
  expect(servers).toMatch(/<ul[^>]*gap-\(--space-xs\)/)
  expect(servers.match(/data-status-row/g)).toHaveLength(2)
  expect(servers).not.toContain('truncate')
  const choices = html.split('aria-label="Customize"')[1].split('</section>')[0]
  expect(choices).toContain('repeat(auto-fill,minmax(min(100%')
  expect(choices).not.toContain('truncate')
})

test('saved relay addresses and their controls can wrap above the paired login fields', () => {
  const url = 'turn:long-relay-name.example.test:3478'
  const html = menu('general', {
    relayPrefs: { ...defaultRelays(), relays: [{ url, username: 'alice' }] },
  })
  const relays = html.split('id="row-user_relays"')[1].split('id="row-')[0]
  expect(relays).toContain(url)
  expect(relays).toContain('Login saved')
  expect(relays).not.toContain('truncate')
  expect(relays).toContain('@md:grid-cols-2')
  expect(relays).toMatch(/flex-wrap[^>]*><label[^>]*>Default for P2P/)
})

test('the preview wraps the name and text in both message layouts, including compact pictures', () => {
  const display = own(useDisplay.getState().display, display => useDisplay.setState({ display }))
  for (const compact of [false, true]) {
    useDisplay.setState({ display: { ...display, compact, compactAvatars: true } })
    const html = menu('display')
    const preview = html.slice(
      html.indexOf('aria-label="Preview"'),
      html.indexOf('id="row-user_display_zoom"')
    )
    expect(preview).toContain('flex-wrap')
    expect(preview).toContain('text-message wrap-anywhere')
    expect(preview).toContain('example.com')
    if (compact) {
      expect(preview).toContain('width:20px')
      expect(preview).toContain('grow basis-24')
    } else expect(preview).toContain('Today at 9:41')
  }
})

test('profile and privacy forms line up with the row headings and allow values to wrap', () => {
  const profile = menu('profile')
  const privacy = menu('privacy')
  for (const [html, id] of [
    [profile, 'limits'],
    [profile, 'profile'],
    [profile, 'sign_in'],
    [privacy, 'blocked'],
  ]) {
    const row = html.split(`id="row-user_${id}"`)[1].split('id="row-')[0]
    expect(row).toMatch(/px-\(--space-md\)[^>]*><h2/)
    expect(row).toContain(rowInsetLook)
  }
  const instance = profile.slice(profile.indexOf('>Instance ID<'))
  expect(instance).toMatch(/<dd class="[^"]*wrap-anywhere/)
  expect(privacy).toMatch(/flex-wrap[^>]*><input[^>]*aria-label="Username to block"/)
})

test('each set of profile shortcuts shares a button style and icon treatment', () => {
  const profile = menu('profile')
  for (const [name, count] of [
    ['Quick settings', 3],
    ['Account options', 3],
    ['Letter actions', 2],
  ] as const) {
    const row = profile.split(`aria-label="${name}"`)[1].split('</div>')[0]
    const buttons = [...row.matchAll(/<button[^>]*class="([^"]*)"[^>]*>(.*?)<\/button>/g)]
    expect(buttons).toHaveLength(count)
    const styles = buttons.map(([, classes, content]) => [classes, content.includes('<svg')])
    for (const style of styles) expect(style).toEqual(styles[0])
  }
})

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
