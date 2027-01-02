import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { ConfigSyncSection, P2pFileTransfer } from '../../components/config_sync'
import { MoveItem } from '../../components/move/move_dialog'
import { AccountProvider } from '../client/react'
import { pillLook } from '../controls'
import { gridLook } from '../layout'
import { item } from '../move/items'
import { createPeerFixture } from './peer_fixture'
import { testAccount } from './test_account'

test('a move keeps long names, the host, status and byte counts readable when rows wrap', () => {
  const host = 'a'.repeat(55) + '.example'
  const name = 'LongIdentity'.repeat(3)
  const files = item('files', 'files', 'https://' + host, 'alex', name, 2 ** 30)
  const render = () => renderToStaticMarkup(<MoveItem item={files} />)
  files.state = 'moving'
  files.done = 2 ** 29
  const moving = render()
  expect(moving).toContain('flex-wrap')
  expect(moving).toContain('wrap-anywhere')
  expect(moving).not.toContain('truncate')
  expect(moving).toContain(name)
  expect(moving).toContain(host)
  expect(moving).toContain('Moving')
  expect(moving).toContain('tabular-nums')
  expect(moving.replace(/<[^>]+>/g, '')).toContain('512.0 MB of 1.00 GB (50%)')
  files.state = 'refused'
  files.reason = 'The account could not sign in'
  const refused = render()
  expect(refused).toContain(pillLook('danger'))
  expect(refused).toContain('Sign in yourself')
  expect(refused).toContain(files.reason)
  expect(refused).not.toContain('512.0 MB')
})

test('Sync config sizes the checklist to its pane and lets Copy wrap past the covered string', () => {
  const html = renderToStaticMarkup(
    <AccountProvider session={testAccount('alex')}>
      <ConfigSyncSection />
    </AccountProvider>
  )
  expect(html).toContain(gridLook('cards', '2xs'))
  expect(html).toMatch(
    /<div class="[^"]*flex-wrap[^"]*"><div class="[^"]*grow basis-48[^"]*"><button[^>]*aria-label="Show config string"/
  )
  expect(html).toContain('aria-label="Copy config string"')
  expect(html).toContain('aria-label="Config string to import"')
})

test('a P2P file has its own encrypted export and import while Sync config keeps P2P optional', () => {
  const account = testAccount('alex', 'https://file-transfer.test')
  const app = createPeerFixture(account, 'alex')
  const render = (mode: 'import' | 'export' | 'sync') =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        {mode === 'sync' ? <ConfigSyncSection /> : <P2pFileTransfer mode={mode} />}
      </AccountProvider>
    )
  const picker = render('import')
  expect(picker).toContain('Paste an encrypted P2P export')
  expect(picker).toContain('Import file')
  expect(picker).not.toContain('Share link')
  expect(render('export')).not.toContain('Download file')
  Object.assign(app.useP2p.getInitialState(), { ik: 'file-key' })
  const encrypted = render('export')
  expect(encrypted).toContain('Passphrase again')
  expect(encrypted).toContain('Include downloaded attachments')
  expect(encrypted).toContain('Create export')
  expect(encrypted).not.toContain('Include P2P identity and history')
  expect(encrypted).not.toContain('Download file')
  expect(encrypted).not.toContain('Share link')
  const sync = render('sync')
  expect(sync).toContain('Include P2P identity and history')
  expect(sync).not.toContain('Passphrase again')
})
