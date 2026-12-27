import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { Workspace } from '../../components/apps/workspace'
import { AccountProvider } from '../client/react'
import { dmWith, user } from './fixtures'
import { testAccount } from './test_account'

function setup() {
  const account = testAccount('alice')
  const dm = dmWith(7, user('bob'))
  account.api.call = (() => {
    throw new Error('The private panel sent a request before consent.')
  }) as typeof account.api.call
  const state = account.store.getState()
  const update = (workspace_apps: boolean, e2ee: boolean, encrypt: boolean, ever = false) => {
    const data = {
      dms: [dm],
      e2ee: { ...state.e2ee, modes: { ...state.e2ee.modes, dms: { 7: { encrypt, ever } } } },
      settings: { ...state.settings, workspace_apps, e2ee },
    }
    Object.assign(account.store.getInitialState(), data)
    account.store.setState(data)
  }
  const render = (id = 7) =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <Workspace server={id} />
      </AccountProvider>
    )
  return { update, render, dm }
}

test('the DM panel requires explicit consent before loading a workspace', () => {
  const { update, render } = setup()
  update(true, true, false)
  const html = render()
  expect(html).toContain('without end-to-end encryption')
  expect(html).toContain('Continue to unencrypted apps')
  expect(html).toContain('Remove all DM apps')
  expect(html).not.toContain('Add app')
  expect(render(99)).not.toContain('Continue to unencrypted apps')
})

test('disabled workspaces or encryption choices only allow removal of DM app data', () => {
  const { update, render, dm } = setup()
  for (const [enabled, site, local, ever] of [
    [false, false, false, false],
    [true, true, true, false],
    [true, true, false, true],
    [true, false, true, false],
  ]) {
    update(enabled, site, local, ever)
    const html = render()
    expect(html).not.toContain('Continue to unencrypted apps')
    expect(html).toContain('Remove all DM apps')
  }
  dm.seal = { ...dm.seal, on: true }
  update(true, false, false)
  expect(render()).not.toContain('Continue to unencrypted apps')
})
