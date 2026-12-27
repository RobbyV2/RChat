import { expect, test } from 'bun:test'
import { renderToStaticMarkup as html } from 'react-dom/server'
import { AppExchange, ExchangePanel, ImportSample } from '../../components/apps/exchange'
import type { InstalledApp } from '../apps/installed'
import { appTemplates } from '../apps/templates'
import { AccountProvider } from '../client/react'
import { me, summary } from './fixtures'
import { testAccount } from './test_account'

const app: InstalledApp = {
  id: 7,
  server: 'club',
  definition: appTemplates[0],
  can_manage: false,
  state: 'on',
  revision: 4,
}

test('only eligible members see the data controls and the closed panel never requests data', () => {
  const account = testAccount('alice')
  const render = () =>
    html(
      <AccountProvider session={account}>
        <AppExchange app={app} />
      </AccountProvider>
    )
  expect(render()).toBe('')
  Object.assign(account.store.getInitialState(), {
    me: me('alice', { servers: [summary('club')] }),
    settings: { ...account.store.getInitialState().settings, workspace_apps: true },
  })
  expect(render()).toContain('Export or import data')
  expect(render()).not.toContain('type="file"')
  Object.assign(account.store.getInitialState(), { guest: true })
  expect(render()).toBe('')
})

test('imports have visible limits and cannot be applied before review', () => {
  const markup = html(<ExchangePanel app={app} />)
  for (const label of [
    'Data collection',
    'Export format',
    'Export all visible pages',
    '500 rows',
    '20 MiB',
    '2 MiB',
    'accept=".json,.csv,.rchat-app"',
  ])
    expect(markup).toContain(label)
  expect(markup).not.toContain('Check with server')
  expect(markup).not.toContain('Import 1 records')
})

test('local preview renders array data as covered, inert text', () => {
  const markup = html(
    <ImportSample
      rows={[
        { collection: 'cards', cid: 'tmp', values: { title: '<img src="x">', status: 'Done' } },
      ]}
    />
  )
  expect(markup).toContain('cards (1)')
  expect(markup).toContain('Row 1 of 1')
  expect(markup).toContain('streamer')
  expect(markup).not.toContain('<img')
  expect(markup).not.toContain('tmp')
})

test('all parts of long records are accessible without rendering unbounded text at once', () => {
  const markup = html(
    <ImportSample
      rows={[{ collection: 'cards', cid: 'tmp', values: { title: 'x'.repeat(4000) } }]}
    />
  )
  expect(markup).toContain('Part 1 of 2')
  expect(markup).toContain('Next part')
  expect(markup).not.toContain('x'.repeat(3000))
})
