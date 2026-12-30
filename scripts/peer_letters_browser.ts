// bun scripts/peer_letters_browser.ts, optionally BROWSER=webkit or firefox.
import assert from 'node:assert/strict'
import { fileURLToPath } from 'node:url'
import tailwind from '@tailwindcss/postcss'
import { chromium, firefox, webkit } from 'playwright-core'
import postcss from 'postcss'
import type {} from '../apps/web/app/lib/__tests__/browser/peer_letters'
import { browserFixture } from './browser_fixture'

const base = fileURLToPath(new URL('../apps/web', import.meta.url))
const from = base + '/app/globals.css'
const { css } = await postcss([tailwind({ base })]).process(await Bun.file(from).text(), { from })
const js = await browserFixture('peer_letters')
const engine =
  process.env.BROWSER === 'webkit' ? webkit : process.env.BROWSER === 'firefox' ? firefox : chromium
const browser = await engine.launch({
  executablePath: process.env[engine.name().toUpperCase() + '_PATH'],
})
const page = await browser.newPage({ viewport: { width: 1280, height: 800 } })
const phone = await browser.newPage({
  viewport: { width: 320, height: 640 },
  hasTouch: true,
  isMobile: engine.name() !== 'firefox',
})
try {
  const errors: Error[] = []
  for (const view of [page, phone]) {
    view.on('pageerror', error => errors.push(error))
    view.setDefaultTimeout(5000)
    await view.route('**/*', async route => {
      if (route.request().url() === 'https://shown.test/')
        return route.fulfill({
          contentType: 'text/html',
          body: `<!doctype html><html><meta name="viewport" content="width=device-width"><style>${css}main{display:flex;flex-direction:column;height:100dvh}</style><body><script type="module" src="/peer.js"></script>`,
        })
      if (route.request().url() === 'https://shown.test/peer.js')
        return route.fulfill({ contentType: 'application/javascript', body: js })
      return route.abort()
    })
  }
  await page.goto('https://shown.test/')
  const entry = (i: number) => page.locator(`[data-mail-item="${i}"] [data-mail-open]`)
  const check = (i: number) => page.locator(`[data-mail-item="${i}"]`).getByRole('checkbox')
  const button = (name: string) => page.getByRole('button', { name, exact: true })
  const rail = page.getByRole('navigation', { name: 'P2P letter folders' })
  const folder = (name: string) =>
    rail.getByRole('button', { name: new RegExp('^' + name) }).click()
  const state = () => page.evaluate(() => window.peerLetters.state())
  const picked = () => page.locator('[data-mail-selected]').count()
  const search = page.getByRole('searchbox', { name: 'Search P2P letters' })
  await entry(0).waitFor()
  await entry(0).press('PageDown')
  assert(await entry(2).evaluate(el => document.activeElement === el))
  await entry(2).press('Home')
  assert(await entry(0).evaluate(el => document.activeElement === el))
  await entry(0).press('c')
  await button('Close composer').click()
  await search.press('c')
  assert.equal(await search.inputValue(), 'c')
  await search.fill('')
  assert.equal(await check(0).getAttribute('aria-describedby'), await entry(0).getAttribute('id'))
  await check(0).click()
  await entry(1).click({ modifiers: ['Shift'] })
  assert.equal(await picked(), 2)
  await button('Mark selected as read').click()
  await page.waitForFunction(() => window.peerLetters.state().lists === 2)
  assert.deepEqual(await state(), { writes: ['read0', 'read1'], reads: 0, lists: 2 })

  await entry(2).press('Control+a')
  assert.equal(await picked(), 3)
  await search.fill('Trip')
  assert.equal(await picked(), 0)
  await entry(0).press('Space')
  await button('Archive selected').click()
  await entry(0).waitFor({ state: 'detached' })
  assert.deepEqual((await state()).writes, ['read0', 'read1', 'archive0'])
  await folder('Sent')
  await entry(0).click({ button: 'right' })
  await page.getByRole('menuitem', { name: 'Move to inbox' }).click()
  await page.waitForFunction(() => window.peerLetters.state().lists === 4)
  assert.equal((await state()).writes.at(-1), 'restore0')
  assert.equal((await state()).reads, 0)

  await folder('Requests')
  await entry(3).waitFor()
  await entry(3).press('Control+a')
  assert.equal(await check(3).count(), 0)
  assert.equal(await picked(), 0)
  await folder('Inbox')
  await entry(0).click()
  const reading = page.getByRole('region', { name: 'P2P conversation' })
  await reading.waitFor()
  await entry(0).dragTo(rail.locator('[data-mail-drop="trash"]'))
  await reading.waitFor({ state: 'detached' })
  assert.equal((await state()).writes.at(-1), 'trash0')

  // The node restarts with the same identity and the same conversation IDs.
  // No retained action or checked copy may reach the replacement writer.
  await entry(1).press('Meta+a')
  assert.equal(await picked(), 2)
  await page.evaluate(() => window.peerLetters.hold())
  await button('Archive selected').click()
  await page.waitForFunction(() => window.peerLetters.state().writes.at(-1) === 'archive1')
  await page.evaluate(() => window.peerLetters.replace())
  await page.getByText('Replacement Trip').waitFor()
  await page.evaluate(() => window.peerLetters.finish())
  await entry(1).press('End')
  assert.equal(await picked(), 0)
  assert.deepEqual((await state()).writes, [
    'read0',
    'read1',
    'archive0',
    'restore0',
    'trash0',
    'archive1',
  ])
  await page.setViewportSize({ width: 320, height: 640 })
  await page.evaluate(() => document.documentElement.style.setProperty('--app-zoom', '2'))
  await check(0).click()
  await entry(0).press('Shift+ArrowDown')
  assert.equal(await picked(), 2)
  assert(
    await page
      .locator('[data-letter-pane="list"]')
      .evaluate(el => el.scrollWidth <= el.clientWidth + 1),
    'Zoomed selection controls should fit the phone width'
  )
  await entry(1).press('Escape')
  assert.equal(await picked(), 0)
  await entry(0).press('p')
  await entry(0).locator('[aria-label="Pinned"]').waitFor()
  await entry(1).press('m')
  await entry(1).locator('[aria-label="Muted"]').waitFor()
  assert.deepEqual((await state()).writes.slice(-2), ['Replacement pin0', 'Replacement mute1'])
  // A failure halfway through a selection leaves only that row checked and retryable.
  await page.evaluate(() => window.peerLetters.refuseOnce('1'))
  const before = await state()
  await entry(0).press('Control+a')
  await button('Archive selected').click()
  await entry(2).waitFor({ state: 'detached' })
  assert.equal(await picked(), 1)
  assert(await check(1).isChecked())
  assert.equal((await state()).lists, before.lists + 1)
  await entry(1).press('e')
  await entry(1).waitFor({ state: 'detached' })
  const after = await state()
  assert.deepEqual(after.writes.slice(before.writes.length), [
    'Replacement archive0',
    'Replacement archive1',
    'Replacement archive2',
    'Replacement archive1',
  ])
  assert.equal(after.reads, before.reads)

  await phone.goto('https://shown.test/')
  await phone.evaluate(() => document.documentElement.style.setProperty('--app-zoom', '2'))
  const tick = phone.locator('[data-mail-item="0"]').getByRole('checkbox')
  await tick.tap()
  const hit = await tick.boundingBox()
  assert(hit && hit.width >= 44 && hit.height >= 44)
  const toolbar = phone.getByRole('group', { name: 'Selected letters' })
  await toolbar.getByRole('button', { name: 'Move selected to trash' }).tap()
  await tick.waitFor({ state: 'detached' })
  assert.deepEqual(await phone.evaluate(() => window.peerLetters.state()), {
    reads: 0,
    writes: ['trash0'],
    lists: 2,
  })
  assert.deepEqual(errors, [])
  console.log(
    engine.name(),
    'P2P mail selection, filing, requests, reader and replacement writer passed'
  )
} catch (error) {
  console.error(await page.locator('body').innerText())
  throw error
} finally {
  await browser.close()
}
