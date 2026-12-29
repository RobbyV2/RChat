// Run with bun scripts/account_overlays_browser.ts and Playwright Chromium installed.
// --menu and --feedback also support BROWSER=firefox and BROWSER=webkit without the Chromium gesture tests.
import assert from 'node:assert/strict'
import { fileURLToPath } from 'node:url'
import postcss from 'postcss'
import tailwind from '@tailwindcss/postcss'
import { chromium, firefox, webkit, type Locator } from 'playwright-core'
import type { ConfigShare } from '../apps/web/app/lib/api/gen'
import { accountTile, openAccountSettings } from './browser_account'
import { browserFixture } from './browser_fixture'
import { serveBrowserCrypto } from './browser_crypto'
import { checkSheetEntry, pullSheetDown } from './browser_sheet'

const local = (path: string) => fileURLToPath(new URL('../' + path, import.meta.url))
const js = await browserFixture('account_overlays')
const stylePath = local('apps/web/app/globals.css')
const { css } = await postcss([tailwind({ base: local('apps/web') })]).process(
  await Bun.file(stylePath).text(),
  { from: stylePath }
)
const example = local('apps/web/public/app-examples/field-notes.json')
const hold = async (target: Locator, held: Locator) => {
  await target.scrollIntoViewIfNeeded()
  const box = await target.boundingBox()
  assert(box)
  const touch = await target.page().context().newCDPSession(target.page())
  try {
    await touch.send('Input.dispatchTouchEvent', {
      type: 'touchStart',
      touchPoints: [{ x: box.x + box.width / 2, y: box.y + box.height / 2 }],
    })
    await held.waitFor()
    await touch.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] })
  } finally {
    await touch.detach()
  }
}
const menuOnly = process.argv.includes('--menu')
const feedbackOnly = process.argv.includes('--feedback')
const engine = ((menuOnly || feedbackOnly) && process.env.BROWSER) || 'chromium'
assert(engine === 'chromium' || engine === 'firefox' || engine === 'webkit')
const browser = await { chromium, firefox, webkit }[engine].launch({
  executablePath: process.env[engine.toUpperCase() + '_PATH'],
})
try {
  for (const viewport of [
    { width: 1280, height: 800 },
    { width: 390, height: 844 },
    ...(menuOnly || feedbackOnly ? [{ width: 320, height: 568 }] : []),
    ...(feedbackOnly ? [{ width: 717, height: 829 }] : []),
  ]) {
    for (const colorScheme of ['dark', 'light'] as const) {
      const hasTouch = viewport.width < 768
      const page = await browser.newPage({ viewport, colorScheme, hasTouch })
      const errors: Error[] = []
      page.on('pageerror', error => errors.push(error))
      page.setDefaultTimeout(5000)
      // Loading the bundled app is separate from waiting for an overlay to respond.
      page.setDefaultNavigationTimeout(30_000)
      let blob: string | null = null
      const calls: (string | undefined)[][] = []
      const created = Math.floor(Date.now() / 1000)
      const link: ConfigShare = {
        id: 'AbC123xyz789',
        created_at: created,
        expires_at: created + 3600,
      }
      await page.route('**/*', async route => {
        const req = route.request()
        const url = new URL(req.url())
        if (url.pathname.includes('/config_shares')) {
          calls.push([url.host, req.headers().authorization, req.method(), url.pathname])
          let result
          if (req.method() === 'POST') {
            blob = req.postDataJSON().blob
            result = link
          } else if (req.method() === 'DELETE') {
            blob = null
            result = { ok: true }
          } else if (url.pathname.endsWith(link.id)) result = { ...link, blob }
          else result = blob ? [link] : []
          return route.fulfill({ json: result })
        }
        if (url.pathname === '/bundle.js')
          return route.fulfill({ contentType: 'application/javascript; charset=utf-8', body: js })
        if (url.pathname !== '/') return route.abort()
        // In quirks mode the toast region never matches :hover and its timer resumes.
        await route.fulfill({
          contentType: 'text/html',
          body: `<!doctype html><html data-theme="${colorScheme}"${viewport.width === 320 ? ' style="--app-zoom:2"' : ''}><meta name="viewport" content="width=device-width"><style>${css}</style><body><script type="module" src="/bundle.js"></script></body></html>`,
        })
      })
      await serveBrowserCrypto(page)
      const button = (name: string) => page.getByRole('button', { name, exact: true })
      const press = async (locator: ReturnType<typeof button>) => {
        if (hasTouch) await locator.tap()
        else await locator.click()
      }
      const feedback = async () => {
        await page.goto('https://shown.test/?feedback')
        const readFor = (ms: number) =>
          page.evaluate(duration => {
            ;(window as Window & { readFor(ms: number): void }).readFor(duration)
          }, ms)
        const results = page.getByRole('region', { name: 'Action results' })
        await button('Show results').focus()
        await page.keyboard.press('Enter')
        await results.getByRole('alert').waitFor()
        await page.keyboard.press('Tab')
        const focused = (el: Locator) => el.evaluate(node => node === document.activeElement)
        assert(await focused(results.getByRole('alert').getByRole('button')))
        await readFor(12_000)
        assert.equal(await results.getByRole('button').count(), 2)
        await page.keyboard.press('Escape')
        assert(await focused(button('Saved')))
        await page.keyboard.press('Escape')
        await results.waitFor({ state: 'detached' })
        assert(await focused(button('Show results')))
        await press(button('Show notification'))
        const notices = page.getByRole('region', { name: 'Notifications' })
        const dismiss = notices.getByRole('button', { name: 'Dismiss' })
        const open = notices.getByRole('button').first()
        const preview = await open.boundingBox()
        const close = await dismiss.boundingBox()
        assert(preview && close && preview.x + preview.width <= close.x)
        assert(close.x + close.width <= viewport.width)
        const unread = await page.locator('[data-unread-banner]').boundingBox()
        const banner = await page.locator('[data-banner]').boundingBox()
        assert(unread && banner && unread.y + unread.height < banner.y)
        assert(banner.y + banner.height < preview.y, 'A banner covered the notification')
        assert(Math.abs(preview.y + preview.height / 2 - close.y - close.height / 2) <= 1)
        assert(close.y + close.height <= viewport.height)
        assert(
          await open
            .locator(':scope > span')
            .last()
            .evaluate(el => el.clientWidth >= 100)
        )
        await button('Mark as read').click({ trial: true })
        await button('Try again').click({ trial: true })
        if (hasTouch) assert(close.width >= 44 && close.height >= 44)
        else {
          await open.hover()
          await page.waitForFunction(
            () =>
              document.querySelector<HTMLElement>('.motion-countdown')?.style.animationPlayState ===
              'paused'
          )
          await readFor(12_000)
          assert(await dismiss.isVisible())
        }
        await press(dismiss)
        await dismiss.waitFor({ state: 'detached' })
      }
      if (feedbackOnly) {
        await feedback()
        assert.deepEqual(errors, [])
        await page.close()
        console.log(`Passed ${engine} feedback ${viewport.width}x${viewport.height} ${colorScheme}`)
        continue
      }
      const tileButton = accountTile(page)
      const switcher = page.getByRole('dialog', { name: 'Switch account', exact: true })
      const action = (name: string) =>
        switcher.locator('[data-profile-actions]').getByRole('button', { name, exact: true })
      if (menuOnly || !process.argv.includes('--enrollment')) {
        await page.goto('https://shown.test/?guest')
        const rail = page.locator('[data-server-rail]')
        const footer = rail.locator(':scope > :last-child')
        const palette = footer.getByRole('button', { name: 'Command palette', exact: true })
        await palette.waitFor()
        assert.equal(await footer.getByRole('button').count(), 1)
        assert.equal(await rail.locator('[data-rail="instance"] [data-switcher-tile]').count(), 1)
        await press(palette)
        await page.getByRole('dialog', { name: 'Command palette' }).waitFor()
        await page.keyboard.press('Escape')
        await openAccountSettings(page)
        await page.locator('[data-settings-section="general"]:visible').click()
        await page.locator('#row-user_theme').waitFor()
        await button('Close settings').click()
        await press(tileButton)
        await action('Exit guest mode').waitFor()
        assert.equal(await tileButton.getAttribute('aria-expanded'), 'true')
        assert(await action('Settings').evaluate(el => el === document.activeElement))
        assert.equal(await action('Log out').count(), 0)
        assert.equal(await action('Site administration').count(), 0)
        await press(action('Exit guest mode'))
        await page.waitForURL('https://shown.test/login')

        await page.goto('https://shown.test/?admin')
        await press(tileButton)
        await action('Log out of reader on RChat').waitFor()
        await action('Site administration').waitFor()
        assert.equal(await action('Exit guest mode').count(), 0)
        assert(await switcher.evaluate(el => el.scrollWidth <= el.clientWidth + 1))
        if (viewport.width < 500)
          for (const item of await switcher.locator('[data-profile-actions] button').all()) {
            const box = await item.boundingBox()
            assert(box && box.width >= 44 && box.height >= 44)
          }
        const member = switcher.locator('[data-account-row]').filter({ hasText: 'Member' })
        await press(member)
        await tileButton.filter({ hasText: 'Member' }).waitFor()
        await press(tileButton)
        await action('Log out of member on RChat').waitFor()
        assert.equal(await action('Site administration').count(), 0)
        await press(action('Log out of member on RChat'))
        await tileButton.filter({ hasText: 'Reader' }).waitFor()
        await press(tileButton)
        await action('Log out').waitFor()
        await member.getByText('Signed out', { exact: true }).waitFor()
        const install = action('Install app')
        assert.equal(await install.count(), 0)
        await page.evaluate(() => {
          window.dispatchEvent(
            Object.assign(new Event('beforeinstallprompt', { cancelable: true }), {
              prompt: async () => document.body.setAttribute('data-prompted', 'true'),
            })
          )
        })
        await press(install)
        await page.locator('body[data-prompted]').waitFor()
        await install.waitFor({ state: 'detached' })
        await press(action('Site administration'))
        await page.waitForURL('**/admin/')
        await switcher.waitFor({ state: 'detached' })
        assert.deepEqual(errors, [])
        if (menuOnly) {
          await page.close()
          console.log(`Passed ${engine} menu ${viewport.width}x${viewport.height} ${colorScheme}`)
          continue
        }
      }
      await page.goto('https://shown.test/?enrollment')
      await button('P2P settings').click()
      const dialog = page.getByRole('dialog', { name: 'Add a P2P identity' })
      for (const entry of ['Turn on P2P', 'Add a P2P identity']) {
        const settings = page.getByRole('dialog', { name: 'Settings' })
        const opener = settings.getByRole('button', { name: entry, exact: true })
        await press(opener)
        assert(
          await dialog.evaluate(el => el.matches(':modal') && el.contains(document.activeElement))
        )
        const trust = dialog.getByRole('button', { name: 'I trust this app' })
        await page.keyboard.press('Tab')
        assert(await dialog.evaluate(el => el.contains(document.activeElement)))
        await press(trust)
        await dialog.getByLabel('Identity name').fill('Work')
        await page.keyboard.press('Escape')
        await dialog.waitFor({ state: 'detached' })
        assert(await opener.evaluate(el => el === document.activeElement))
        await page.keyboard.press('Enter')
        await press(dialog.getByRole('button', { name: 'Cancel' }))
        await dialog.waitFor({ state: 'detached' })
        assert(await opener.evaluate(el => el === document.activeElement))
        await press(opener)
        if (viewport.width < 500) await page.touchscreen.tap(2, 2)
        else await page.mouse.click(2, 2)
        await dialog.waitFor({ state: 'detached' })
        assert(await opener.evaluate(el => el === document.activeElement))
        if (entry === 'Turn on P2P') {
          await press(opener)
          await press(dialog.getByRole('button', { name: 'I trust this app' }))
          await dialog.getByLabel('Identity name').fill('Main')
          await press(dialog.getByRole('button', { name: 'Continue', exact: true }))
          await press(dialog.getByRole('button', { name: 'Create without a recovery phrase' }))
          await dialog.waitFor({ state: 'detached' })
          await press(button('P2P settings'))
        }
      }
      await button('Close settings').click()

      await press(button('Add a P2P identity'))
      await press(dialog.getByRole('button', { name: 'I trust this app' }))
      await dialog.getByLabel('Identity name').fill('Home entry')
      await press(dialog.getByRole('button', { name: 'Cancel' }))
      const focusedRow = switcher.locator('[data-account-row]:focus')
      const openSwitcher = async () => {
        await press(tileButton)
        await focusedRow.waitFor({ state: 'attached' })
      }
      if (viewport.width < 500) {
        await checkSheetEntry(switcher, async () => {
          await openSwitcher()
          const first = await focusedRow.getAttribute('data-account-row')
          await page.keyboard.press('ArrowDown')
          assert.notEqual(await focusedRow.getAttribute('data-account-row'), first)
        })
        await pullSheetDown(switcher.locator('h2'))
        await switcher.waitFor({ state: 'detached' })
        assert(await tileButton.evaluate(el => el === document.activeElement))
        await page.emulateMedia({ reducedMotion: 'reduce' })
        await checkSheetEntry(switcher, openSwitcher, 'instant')
        await pullSheetDown(switcher.locator('[data-sheet-grip]'))
        await switcher.waitFor({ state: 'detached' })
        await page.emulateMedia({ reducedMotion: 'no-preference' })
        await openSwitcher()
      } else {
        await openSwitcher()
        const box = await switcher.boundingBox()
        assert(box && box.x > 0 && box.y < 20, 'The desktop switcher stays beside the rail')
      }
      await action('Log out').waitFor()
      assert.equal(await action('Site administration').count(), 0)
      await press(switcher.getByRole('button', { name: 'Manage accounts', exact: true }))
      const manage = page.getByRole('dialog', { name: 'Manage accounts' })
      await press(manage.getByRole('button', { name: 'Account actions', exact: true }).first())
      await press(manage.getByRole('button', { name: 'Add a P2P identity' }))
      await press(manage.getByRole('button', { name: 'I trust this app' }))
      await manage.getByLabel('Identity name').fill('Switcher entry')
      await press(manage.getByRole('button', { name: 'Cancel' }))
      assert.deepEqual(errors, [])
      if (process.argv.includes('--enrollment')) {
        await page.close()
        continue
      }
      await feedback()
      await page.goto('https://shown.test/')
      await button('Owner settings').click()
      await button('Create link').click()
      const share = 'https://owner.test/config/' + link.id + '/'
      await page.getByLabel('Config link', { exact: true }).waitFor()
      assert.equal(await page.getByLabel('Config link', { exact: true }).inputValue(), share)
      assert.equal(await page.locator('[data-qr]').getAttribute('data-qr'), share)
      await page.context().grantPermissions(['clipboard-read', 'clipboard-write'])
      const copyLink = page
        .getByRole('listitem')
        .filter({ hasText: link.id })
        .getByRole('button', { name: 'Copy link' })
      await copyLink.click()
      await page
        .getByRole('status')
        .filter({ hasText: /^Copied$/ })
        .first()
        .waitFor()
      assert.equal(await page.evaluate(() => navigator.clipboard.readText()), share)
      await page.evaluate(async () => {
        await navigator.clipboard.writeText('previous')
        Object.defineProperty(navigator.clipboard, 'writeText', {
          configurable: true,
          value: undefined,
        })
      })
      await copyLink.click()
      assert.equal(await page.evaluate(() => navigator.clipboard.readText()), share)
      assert.equal(await copyLink.evaluate(el => el === document.activeElement), true)
      await page.evaluate(() => {
        document.execCommand = () => false
      })
      await copyLink.click()
      await page.getByRole('alert').filter({ hasText: "Couldn't copy." }).waitFor()
      assert.equal(await copyLink.getAttribute('data-tooltip'), 'Copy link')
      await page.evaluate(() => {
        Reflect.deleteProperty(navigator.clipboard, 'writeText')
        Reflect.deleteProperty(document, 'execCommand')
      })
      await page.getByLabel('Config string to import').fill(share)
      await button('Preview').click()
      await page.getByRole('list', { name: 'What will change' }).waitFor()
      await button('Revoke link').click()
      await button('Revoke link').waitFor({ state: 'detached' })
      assert.deepEqual(
        calls,
        [
          ['GET', ''],
          ['POST', ''],
          ['GET', ''],
          ['GET', '/' + link.id],
          ['DELETE', '/' + link.id],
          ['GET', ''],
        ].map(([method, suffix]) => [
          'owner.test',
          'Bearer owner-token',
          method,
          '/api/config_shares' + suffix,
        ])
      )
      await button('Close settings').click()

      const owner = page.getByRole('region', { name: 'Owner account rail and overlays' })
      const shown = page.getByRole('region', { name: 'Shown account overlays' })
      const tile = owner.getByRole('button', { name: 'Garden', exact: true })
      if (viewport.width < 500) {
        await hold(tile, owner.locator('[data-lifted]'))
      } else {
        await tile.click({ button: 'right' })
      }
      const previews = page.getByRole('menuitem', { name: 'App previews', exact: true })
      await previews.waitFor()
      assert.equal(
        await owner.locator('[data-account-menu-open]').getAttribute('data-account-menu-open'),
        'true'
      )
      assert.equal(
        await shown.locator('[data-account-menu-open]').getAttribute('data-account-menu-open'),
        'false'
      )
      if (viewport.width < 500) await previews.tap()
      else await previews.click()
      await owner.getByRole('dialog', { name: 'App previews' }).waitFor()
      assert.equal(await shown.getByRole('dialog', { name: 'App previews' }).count(), 0)
      const picker = page.waitForEvent('filechooser')
      await owner.getByRole('button', { name: 'Choose app definition' }).click()
      await (await picker).setFiles(example)
      const consent = page.getByRole('dialog', { name: 'Open this app?' })
      await consent.getByRole('button', { name: 'Open', exact: true }).click()
      await page.getByRole('region', { name: 'App: Field notes' }).waitFor()
      await button('Close').click()
      await page.getByRole('dialog', { name: 'App previews' }).waitFor({ state: 'detached' })
      await button('Ring owner').click()
      const ring = page.getByRole('alertdialog', { name: 'Incoming call' })
      assert.match(await ring.innerText(), /reader@owner.test/)
      await ring.getByRole('button', { name: 'Decline' }).click()
      await ring.waitFor({ state: 'detached' })
      await button('Ring owner').click()
      await ring.getByRole('button', { name: 'Accept' }).click()
      await page
        .getByRole('dialog', { name: 'Switch call?' })
        .getByRole('button', { name: 'Switch', exact: true })
        .click()

      const relayOpener = button('Prompt both relays')
      await relayOpener.click()
      const relay = page.getByRole('dialog', { name: 'Unknown relay' })
      const ownerRelay = relay.filter({ hasText: 'relay.owner.test' })
      assert(
        await ownerRelay
          .getByRole('button', { name: 'Deny' })
          .evaluate(el => el === document.activeElement)
      )
      await page.keyboard.press('Escape')
      await ownerRelay.waitFor({ state: 'detached' })
      await relay.getByRole('button', { name: 'Allow once' }).click()
      assert(await relayOpener.evaluate(el => el === document.activeElement))
      assert.deepEqual(await page.evaluate(() => JSON.parse(document.body.dataset.events!)), [
        'owner.test call_decline',
        'owner DM 3 push',
        'left shown call',
        'owner.test capture',
        'owner.test call_accept',
        'owner.test deny',
        'shown.test once',
      ])
      const dm = page.getByRole('region', { name: 'Other DM' })
      const handoff = page.getByRole('dialog', { name: 'Switch call?' })
      const contact = page.getByRole('region', { name: 'Online contact' })
      const cameras = [dm, contact].map(region => region.locator('[data-call-split="video"]'))
      await Promise.all(cameras.map(camera => camera.waitFor()))
      await button('Toggle site cameras').click()
      await Promise.all(cameras.map(camera => camera.waitFor({ state: 'hidden' })))
      assert.equal(await dm.locator('[data-call-split="voice"]').isVisible(), true)
      assert.equal(await contact.locator('[data-call-split="voice"]').isVisible(), true)
      await button('Toggle site cameras').click()
      await Promise.all(cameras.map(camera => camera.waitFor()))
      await contact.getByRole('button', { name: 'Call, direct (P2P)', exact: true }).click()
      await handoff.getByRole('button', { name: 'Cancel' }).click()
      await dm.getByRole('button', { name: 'Call', exact: true }).click()
      await handoff.getByRole('button', { name: 'Cancel' }).click()

      const options = dm.getByRole('button', { name: 'Call options', exact: true })
      const route = page.getByRole('menuitemradio', { name: 'Through server' })
      if (viewport.width < 500)
        await hold(dm.getByRole('button', { name: 'Call', exact: true }), route)
      else if (colorScheme === 'dark') await options.click()
      else await options.press('Enter')
      if (viewport.width < 500) await route.tap()
      else if (colorScheme === 'dark') await route.click()
      else await route.press('Enter')
      await handoff.getByRole('button', { name: 'Switch', exact: true }).click()
      assert.deepEqual(
        await page.evaluate(() => JSON.parse(document.body.dataset.events!).slice(-3)),
        ['owner.test call_leave', 'owner.test capture', 'owner.test call_start']
      )
      assert.deepEqual(errors, [])
      await page.close()
      console.log(`Passed ${viewport.width}x${viewport.height} ${colorScheme}`)
    }
  }
} finally {
  await browser.close()
}
