// With a built server and web app running on RCHAT_WEB_PORT, run bun scripts/identity/guided_setup_browser.ts.
import assert from 'node:assert/strict'
import type { Page } from 'playwright-core'
import type {
  AdminAccount,
  AdminProtections,
  ApiErrorBody,
  TotpEnrolment,
  ServerDetail,
} from '../../apps/web/app/lib/api/gen'
import { openAccountSettings } from '../browser_account'
import { layoutCheck, scenarios } from './browser'
import { OFFLINE_AFTER_MS } from '../../apps/web/app/lib/banners'
import type { Site } from './instance'
import { codeFor } from './totp'

async function guidedSetup(
  { base, register, password, api }: Site,
  page: Page,
  mobile: boolean,
  anotherPage: () => Promise<Page>
) {
  const admin = await register('sasha')
  const patch = (hours: number, status = 200) =>
    api<ApiErrorBody>(
      '/admin/settings',
      'PATCH',
      admin,
      { protection_totp: 'everyone', protection_totp_grace_hours: hours },
      status
    )
  const counts = async (met: number, grace: number, overdue: number) => {
    const state = await api<AdminProtections>('/admin/protections', 'GET', admin)
    assert.equal(state.no_usable_admin, false)
    const row = state.keys.find(k => k.key === 'totp')
    assert.deepEqual([row?.met, row?.grace, row?.overdue], [met, grace, overdue])
  }
  const refused = await patch(0, 400)
  assert.match(refused.error, /leave no site admin/)
  const uri = '/me/two_factor/totp'
  const enrol = await api<TotpEnrolment>(uri, 'POST', admin, { reauth: { password } })
  await api(uri, 'PUT', admin, {
    enrolment: enrol.enrolment,
    code: codeFor(enrol.key),
    sign_out_others: false,
  })
  const name = 'morgan'
  const token = await register(name)
  const server = await api<ServerDetail>('/servers', 'POST', token, { name: 'orchard' })
  const channel = server.channels.find(c => c.kind === 'text')
  assert(channel)
  const channelUrl = base + '/s/' + server.name + '/' + channel.id + '/'
  const composer = page.locator('textarea[data-composer]:visible').first()
  const button = (name: string) => page.getByRole('button', { name, exact: true }).last()
  const heading = page.getByRole('heading', { name: /requires a few things before you continue/ })
  const login = async (client: Page) => {
    await client.goto(base + '/login/')
    await client.getByRole('textbox', { name: 'Username' }).fill(name)
    await client.getByLabel('Password', { exact: true }).fill(password)
    await client.locator('form button[type=submit]').last().click()
    await client.waitForURL(url => !url.pathname.startsWith('/login'))
  }
  const peer = await anotherPage()
  await login(peer)
  const peerButton = (name: string) => peer.getByRole('button', { name, exact: true }).first()
  const showRail = async () => {
    if (mobile) await peerButton('Menu').click()
  }
  await showRail()
  await peerButton('Peer-to-peer').click()
  await peerButton('Turn on P2P').click()
  await peerButton('I trust this app').click()
  await peer.getByRole('textbox', { name: 'Identity name' }).fill('Local')
  await peerButton('Continue').click()
  await peerButton('Create without a recovery phrase').click()
  await peer
    .locator('[data-p2p-status="online"]')
    .first()
    .waitFor({ state: 'attached', timeout: 60000 })
  await Bun.sleep(3100)
  await login(page)
  await page.goto(channelUrl)
  await composer.waitFor()
  const original = page.url()
  await patch(1)
  await heading.waitFor()
  await page.getByText(/You have until/).waitFor()
  await counts(1, 1, 0)
  await layoutCheck(page)
  await button('Later').click()
  await page
    .getByText(/Set up authenticator codes by/)
    .first()
    .waitFor()
  await composer.waitFor()
  if (mobile) await button('Menu').click()
  await openAccountSettings(page)
  await page.locator('[data-settings-section="security"]').click()
  await button('Set up two-factor').waitFor()
  await patch(0)
  await heading.waitFor()
  await page.getByRole('dialog').waitFor({ state: 'hidden' })
  assert.equal(await button('Later').count(), 0)
  await counts(1, 0, 1)
  // Local P2P keeps working while the same hosted account is restricted.
  await peerButton('Show my code').click()
  const card = peer.locator('textarea[data-p2p-card]')
  assert((await card.inputValue()).length > 0)
  await peer.keyboard.press('Escape')
  await showRail()
  await peer.locator('[data-home-button]:visible').first().click()
  await peerButton('Open local P2P').click()
  await peerButton('Show my code').waitFor()
  await Bun.sleep(OFFLINE_AFTER_MS + 200)
  assert.equal(await peer.locator('[data-connection-lost]').count(), 0)
  await peer.close()
  await layoutCheck(page)
  await button('Set up an authenticator app').click()
  const dialog = page.getByRole('dialog').last()
  await dialog.getByLabel('Current password', { exact: true }).fill(password)
  await button('Confirm password').click()
  await page.getByRole('img', { name: 'Authenticator setup QR code' }).waitFor()
  const key = await dialog.locator('code').first().innerText()
  const code = codeFor(key)
  assert(code)
  await page.getByLabel('Authenticator code', { exact: true }).fill(code)
  await button('Turn on').click()
  await page.getByRole('heading', { name: 'Save your recovery codes' }).waitFor()
  const codes = await dialog.locator('li code').allTextContents()
  assert.equal(new Set(codes).size, 10)
  // The aggregate counts can be a minute old. Account details are live.
  const detail = await api<AdminAccount>('/admin/users/' + name, 'GET', admin)
  assert.equal(detail.two_factor, 'on')
  await page.evaluate(() => {
    Object.defineProperty(navigator.clipboard, 'writeText', {
      value: async (text: string) => {
        const codes = Array.from(
          document.querySelectorAll('[role=dialog] li code'),
          node => node.textContent
        )
        document.documentElement.toggleAttribute('data-copy-ok', text.trim() === codes.join('\n'))
      },
    })
    new MutationObserver((mutations, observer) => {
      for (const mutation of mutations)
        for (const node of mutation.addedNodes) {
          if (!(node instanceof HTMLIFrameElement) || !node.srcdoc) continue
          const sheet = new DOMParser().parseFromString(node.srcdoc, 'text/html')
          const codes = (doc: Document) =>
            Array.from(doc.querySelectorAll('li code'), el => el.textContent).join('\n')
          document.documentElement.toggleAttribute(
            'data-print-ok',
            codes(sheet) === codes(document)
          )
          observer.disconnect()
        }
    }).observe(document.body, { childList: true })
  })
  await button('Copy').click()
  await page.locator(':root[data-copy-ok]').waitFor({ state: 'attached' })
  await button('Print').click()
  await page.locator(':root[data-print-ok]').waitFor({ state: 'attached' })
  const download = page.waitForEvent('download')
  await button('Download').click()
  const file = await download
  const saved = await Bun.file(await file.path()).text()
  assert(saved.trim() === codes.join('\n'), 'Download matches the displayed codes')
  await file.delete()
  await page.keyboard.press('Escape')
  await page.getByText('Confirm that you saved the codes before closing.').waitFor()
  assert(await button('Done').isDisabled())
  await page.getByText('I saved them somewhere safe').click()
  await button('Done').click()
  await heading.waitFor({ state: 'hidden' })
  await page.getByRole('heading', { name: 'Save your recovery codes' }).waitFor({ state: 'hidden' })
  if (await page.getByRole('dialog').count()) await page.keyboard.press('Escape')
  await composer.waitFor()
  assert.equal(page.url(), original)
  await composer.fill('Back in the orchard')
  await page.keyboard.press('Enter')
  await page.getByText('Back in the orchard', { exact: true }).first().waitFor()
}

await scenarios('guided setup', guidedSetup)
