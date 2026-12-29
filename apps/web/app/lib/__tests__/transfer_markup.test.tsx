import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { ConfigSyncSection } from '../../components/config_sync'
import { MoveItem } from '../../components/move/move_dialog'
import { AccountProvider } from '../client/react'
import { pillLook } from '../controls'
import { gridLook } from '../layout'
import { item } from '../move/items'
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
