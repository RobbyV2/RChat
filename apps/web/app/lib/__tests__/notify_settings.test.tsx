import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { NotificationsSection } from '../../components/notify_settings'
import { PushAccountSettings } from '../../components/push_account_settings'
import { AccountProvider } from '../client/react'
import { EMPTY_NOTIFY, setKind, setMute } from '../notify'
import { notifications, setNotifier } from '../platform'
import { fakeNotifier } from './fake_notifier'
import { own } from './helpers/fixture'
import { testAccount } from './test_account'

test('opening device preferences does not prompt or show an empty overrides section', () => {
  const account = testAccount('alice')
  const system = fakeNotifier()
  own(notifications(), setNotifier)
  setNotifier(system)
  const render = () =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <NotificationsSection />
      </AccountProvider>
    )
  const html = render()
  expect(html).toContain('Desktop notifications')
  expect(html).not.toContain('Custom settings')
  expect(html).not.toContain('Reset all')
  expect(html).not.toContain('Send test notification')
  expect(system.permission()).toBe('default')
  system.reminder = async () => {}
  Object.assign(account.store.getInitialState(), {
    notifyPrefs: setMute(EMPTY_NOTIFY, { kind: 'dm', id: 12 }, 'forever'),
  })
  const phone = render()
  expect(phone).toContain('Device notifications')
  expect(phone).toContain('Custom settings')
  expect(phone).toContain('Reset all')
  expect(phone).toContain('DM 12')
  expect(system.shown).toEqual([])
})

test('account alerts show a compact count, supported options and a separate quiet-hours switch', () => {
  const account = testAccount('alice')
  const render = (push: boolean, wakes: boolean) => {
    Object.assign(account.store.getInitialState(), {
      instance: { features: { web_push: push, peer_wakes: wakes } },
      notifyPrefs: setKind(EMPTY_NOTIFY, 'dms', false),
    })
    return renderToStaticMarkup(
      <AccountProvider session={account}>
        <PushAccountSettings />
      </AccountProvider>
    )
  }
  expect(render(false, false)).toBe('')
  const ordinary = render(true, false)
  expect(ordinary).toContain('<details>')
  expect(ordinary).toContain('Alert types')
  expect(ordinary).toContain('4 of 5 on')
  expect(ordinary).not.toContain('Wake this account')
  expect(ordinary.indexOf('Quiet hours')).toBeGreaterThan(ordinary.indexOf('</details>'))
  const peers = render(true, true)
  expect(peers).toContain('5 of 6 on')
  expect(peers).toContain('Wake this account')
})
