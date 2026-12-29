import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import {
  AppRouterContext,
  type AppRouterInstance,
} from 'next/dist/shared/lib/app-router-context.shared-runtime'
import {
  AccountSwitcherTile,
  ManageAccounts,
  SwitcherDialog,
} from '../../components/account_switcher'
import { ServerRail } from '../../components/server_rail'
import { LinkPage } from '../../components/ui'
import { client } from '../client/client'
import { AccountProvider } from '../client/react'
import type { AccountSession } from '../client/session'
import { usePalette } from '../palette'
import { Secret } from '../secret'
import { me } from './fixtures'
import { own } from './helpers/fixture'
import { pinEmptyBook } from './home_instance'
import { testAccount } from './test_account'

pinEmptyBook()

function render(account: AccountSession, children: React.ReactNode) {
  Object.assign(account.store.getInitialState(), account.store.getState())
  return renderToStaticMarkup(
    <AccountProvider session={account}>
      <AppRouterContext.Provider value={{} as AppRouterInstance}>
        {children}
      </AppRouterContext.Provider>
    </AccountProvider>
  )
}

const menu = (account: AccountSession) => render(account, <SwitcherDialog initialManage={false} />)

test('the rail keeps the command palette and an account menu even before the book loads', () => {
  const account = testAccount('root')
  account.store.setState({ me: me('root', { is_site_admin: true }) })
  const palette = usePalette.getInitialState()
  own(palette.open, open => (palette.open = open))
  palette.open = () => {}
  const html = render(account, <ServerRail />)
  const tile = html.match(/<button[^>]*data-switcher-tile[^>]*>/)?.[0]
  expect(tile).toContain('aria-haspopup="dialog"')
  expect(tile).toContain('Account menu and settings')
  expect(html).toContain('aria-label="Command palette"')
  for (const name of ['Settings', 'Site administration', 'Log out', 'Toggle theme', 'Install app'])
    expect(html).not.toContain(`aria-label="${name}"`)
})

test('the switcher only offers site administration to the account with that permission', () => {
  const admin = testAccount('root')
  const member = testAccount('member')
  admin.store.setState({ me: me('root', { is_site_admin: true }) })
  for (const account of [admin, member]) {
    const html = menu(account)
    expect(html).toContain('aria-label="Settings"')
    expect(html).toContain('aria-label="Log out"')
    expect(html.includes('aria-label="Site administration"')).toBe(account === admin)
    expect(html).not.toContain('Exit guest mode')
    expect(html).not.toContain('Toggle theme')
    expect(html).not.toContain('Install app')
  }
  expect(render(admin, <SwitcherDialog initialManage />)).not.toContain('data-profile-actions')
  expect(render(admin, <ManageAccounts />)).not.toContain('data-profile-actions')
})

test('a guest can leave the visit, and a signed-out visitor can change the theme', () => {
  const account = testAccount('alice')
  const link = (
    <LinkPage closeTitle="Close" onClose={() => {}}>
      Invite
    </LinkPage>
  )
  expect(render(account, link)).not.toContain('Toggle theme')
  account.store.setState({ me: null, guest: true })
  const guest = menu(account)
  expect(guest).toContain('aria-label="Settings"')
  expect(guest).toContain('aria-label="Exit guest mode"')
  expect(guest).not.toContain('Log out')
  expect(guest).not.toContain('Site administration')
  expect(render(account, link)).not.toContain('Toggle theme')
  account.store.setState({ guest: false })
  expect(menu(account)).not.toContain('Exit guest mode')
  expect(render(account, link)).toContain('aria-label="Toggle theme"')
})

test('multiple accounts identify the session that will end except in streamer mode', () => {
  const account = testAccount('alice', 'https://menu.test')
  account.store.setState({ token: Secret.of('tok'), streamer: false })
  own(client.shown(), previous => client.show(previous, 'none'))
  client.show(account, 'none')
  const { origin, name } = account.conn
  client.book.setState({
    instances: [
      {
        origin,
        name,
        id: 'menu',
        guest: true,
        accounts: [
          {
            username: 'alice',
            display: null,
            avatar: null,
            added: 1,
            connect: true,
            identities: [],
          },
        ],
      },
    ],
  })
  expect(render(account, <AccountSwitcherTile />)).toContain('Acting as alice')
  expect(menu(account)).toContain(`aria-label="Log out of alice on ${name}"`)
  account.store.setState({ streamer: true })
  expect(menu(account)).toContain('aria-label="Log out"')
  expect(menu(account)).not.toContain('Log out of alice')
})

test('the rail and the account row show the same capped count and retain the exact total', () => {
  const account = testAccount('alice', 'https://switch.test')
  const { origin, name } = account.conn
  const other = testAccount('bob', origin)
  account.store.setState({ token: Secret.of('alice') })
  other.store.setState({
    token: Secret.of('bob'),
    pings: { d1: { scope: 'd1', server: null, bulk: 120, bulkUntil: 120, ids: [] } },
  })
  other.counts.modeChanged()
  own(client.shown(), previous => client.show(previous, 'none'))
  client.show(account, 'none')
  client.book.setState({
    instances: [
      {
        origin,
        name,
        id: 'switch',
        guest: false,
        accounts: ['alice', 'bob'].map(username => ({
          username,
          display: null,
          avatar: null,
          added: 1,
          connect: true,
          identities: [],
        })),
      },
    ],
  })
  for (const html of [render(account, <AccountSwitcherTile />), menu(account)]) {
    expect(html).toContain('data-ping-badge="120"')
    expect(html).toContain('>99+<')
    expect(html).toContain('120 notifications')
  }
})
