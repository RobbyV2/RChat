// Run by the ignored oidc::tests::client_login_chromium test with the local Rust fake IdP.
import assert from 'node:assert/strict'
import { createHash, randomBytes } from 'node:crypto'
import { createServer } from 'node:http'
import process from 'node:process'
import { chromium } from 'playwright-core'
import { responseBody } from '../browser_api.ts'
const [clientOrigin, instance, username] = process.argv.slice(2)
const mobile = process.env.RCHAT_SSO_MOBILE === '1'
const browser = await chromium.launch()
try {
  const context = await browser.newContext({
    serviceWorkers: 'block',
    ...(mobile ? { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true } : {}),
  })
  const page = await context.newPage()
  await page.goto(clientOrigin + '/login/')
  const address = page.getByLabel('Instance address', { exact: true })
  await address.fill(instance)
  await address.press('Enter')
  await page.getByRole('button', { name: 'I trust this app' }).click()
  // The local fake provider's subsequent sign-ins claim “river”. A password
  // account with that name forces the real exchange through its username picker.
  const local = 'river'
  const password = randomBytes(16).toString('hex')
  const registration = await globalThis.fetch(instance + '/api/auth/register', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ username: local, password, avatar_kind: 'identicon' }),
  })
  assert.equal(registration.ok, true, 'register fixture account')
  await page.getByLabel('Username', { exact: true }).fill(local)
  await page.getByLabel('Password', { exact: true }).fill(password)
  await page.locator('[data-add-instance-step] form button[type=submit]').click()
  const tile = page.locator('[data-switcher-tile]:visible')
  async function openNavigation() {
    if (!mobile) return
    const menu = page
      .getByRole('button', {
        name: /Open navigation|Open menu|Open sidebar|Show navigation|^Menu$/i,
      })
      .filter({ visible: true })
      .first()
    await tile.or(menu).first().waitFor()
    if (!(await tile.isVisible())) await menu.click()
  }
  async function openSwitcher() {
    await openNavigation()
    await tile.click()
  }

  await openSwitcher()
  await page.getByRole('button', { name: /Add an account on/ }).click()
  let exchanges = 0
  context.on('request', r => {
    if (new globalThis.URL(r.url()).pathname.endsWith('/auth/oidc/exchange')) exchanges++
  })
  for (const approve of [false, true]) {
    const opened = page.waitForEvent('popup')
    await page.getByRole('button', { name: 'Continue with Fixture provider' }).click()
    const popup = await opened
    await popup
      .getByRole('heading', {
        name:
          'Sign in to ' +
          new globalThis.URL(instance).host +
          ' for the app at ' +
          clientOrigin +
          '?',
      })
      .waitFor()
    const allow = popup.getByRole('button', { name: 'Allow' })
    await allow.waitFor()
    assert.equal(exchanges, 0)
    const close = popup.waitForEvent('close')
    await popup.getByRole('button', { name: approve ? 'Allow' : 'Cancel' }).click()
    await close
    if (!approve) {
      await page.getByText('Sign-in was cancelled.').waitFor()
      assert.equal(exchanges, 0)
      const pinned = await context.newPage()
      const pinnedPath = '/@' + local + '@' + new globalThis.URL(instance).host + '/'
      await pinned.goto(clientOrigin + '/login/?next=' + encodeURIComponent(pinnedPath))
      for (const label of ['Continue with Fixture provider', 'Restart sign-in as ' + local]) {
        const opened = pinned.waitForEvent('popup')
        await pinned.getByRole('button', { name: label }).click()
        const prompt = await opened
        await prompt.getByRole('button', { name: 'Allow' }).click()
        await pinned
          .getByText(
            'This provider account is not linked to ' +
              local +
              ' on ' +
              new globalThis.URL(instance).host +
              '. Restart sign-in with the provider account linked to that username.'
          )
          .waitFor()
        assert.equal(await pinned.getByRole('heading', { name: 'Pick a username' }).count(), 0)
      }
      await pinned.close()
      exchanges = 0
    }
  }
  await page.getByRole('heading', { name: 'Pick a username' }).waitFor()
  const picker = page
    .locator('form')
    .filter({ has: page.getByRole('heading', { name: 'Pick a username' }) })
  await picker.getByLabel('Username').fill(username)
  await picker.getByRole('button', { name: 'Continue', exact: true }).click()
  await page.waitForFunction(
    user => globalThis.localStorage.getItem('rchat_book')?.includes('"username":"' + user + '"'),
    username
  )
  assert.equal(exchanges, 2)
  assert.equal(new globalThis.URL(page.url()).origin, clientOrigin)
  await openSwitcher()
  const row = page.locator(
    '[data-account-row=' + JSON.stringify(JSON.stringify([instance, username, null])) + ']'
  )
  const sibling = page.locator(
    '[data-account-row=' + JSON.stringify(JSON.stringify([instance, local, null])) + ']'
  )
  await sibling.click()
  await page.waitForFunction(user => globalThis.history.state?.acct?.startsWith(user + '@'), local)
  await openSwitcher()
  await row.click()
  await page.waitForFunction(
    user => globalThis.history.state?.acct?.startsWith(user + '@'),
    username
  )
  await openSwitcher()
  await sibling.click()
  await page.waitForFunction(user => globalThis.history.state?.acct?.startsWith(user + '@'), local)
  await openSwitcher()
  await page
    .getByRole('dialog', { name: 'Switch account', exact: true })
    .getByRole('button', { name: 'Settings', exact: true })
    .click()
  await page.locator('[data-settings-section=profile]').click()
  await page.locator('[data-settings-logout]').click()
  await page.waitForURL(u => u.pathname === '/login/')
  const standalone = page.waitForEvent('popup')
  await page.getByRole('button', { name: 'Continue with Fixture provider' }).click()
  const prompt = await standalone
  const me = page.waitForResponse(r => r.url().endsWith('/auth/oidc/exchange') && r.ok())
  await prompt.getByRole('button', { name: 'Allow' }).click()
  const response = await responseBody(await me)
  assert.equal(response.user.username, username)
  await page.waitForURL(
    u => u.pathname === '/@' + username + '@' + new globalThis.URL(instance).host + '/'
  )
  await openNavigation()
  await tile.waitFor()
  // The CLI starts a browser outside RChat. There is no window.opener to
  // acknowledge a web popup, and no navigation to loopback before consent.
  const returns = []
  const listener = createServer((req, res) => {
    const url = new globalThis.URL(req.url, 'http://127.0.0.1')
    if (url.pathname === '/sso') returns.push(url.searchParams)
    res.writeHead(200, { 'Content-Type': 'text/plain', 'Cache-Control': 'no-store' })
    res.end('Return to the terminal')
  })
  await new Promise((resolve, reject) => {
    listener.once('error', reject)
    listener.listen(0, '127.0.0.1', resolve)
  })
  try {
    const port = String(listener.address().port)
    for (const approve of [false, true]) {
      const verifier = randomBytes(32).toString('base64url')
      const state = randomBytes(32).toString('base64url')
      const url = new globalThis.URL(instance + '/api/auth/oidc/fake/start')
      url.search = new globalThis.URLSearchParams({
        return: 'loopback',
        port,
        state,
        challenge: createHash('sha256').update(verifier).digest('base64url'),
      }).toString()
      const tab = await context.newPage()
      await tab.goto(url.href)
      await tab.getByRole('heading', { name: /RChat command line/ }).waitFor()
      assert.equal(returns.length, 0)
      await tab.getByRole('button', { name: approve ? 'Allow' : 'Cancel' }).click()
      await tab.waitForURL(u => u.origin === 'http://127.0.0.1:' + port && u.pathname === '/sso')
      assert.equal(returns.length, 1)
      const query = returns.shift()
      assert.equal(query.get('state'), state)
      if (approve) {
        const exchanged = await globalThis.fetch(instance + '/api/auth/oidc/exchange', {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ code: query.get('code'), verifier }),
        })
        assert.equal(exchanged.status, 200)
        assert.equal((await exchanged.json()).user.username, username)
      } else {
        assert.equal(query.get('error'), 'denied')
        assert.equal(query.has('code'), false)
      }
      await tab.close()
    }
  } finally {
    listener.closeAllConnections()
    await new Promise(resolve => listener.close(resolve))
  }
  globalThis.console.log(
    'PASS cross-origin static client with real OIDC endpoints and a local fake provider: exact-origin consent, cancel, approve, pinned mismatch and restart, username selection, switching two accounts, standalone sign-in to the existing sibling and CLI loopback consent'
  )
} finally {
  await browser.close()
}
