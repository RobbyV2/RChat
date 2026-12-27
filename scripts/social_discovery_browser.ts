// bun scripts/social_discovery_browser.ts. Uses the production CSS and real
// controls against an isolated in-memory page with no external traffic.
import assert from 'node:assert/strict'
import { fileURLToPath } from 'node:url'
import { join } from 'node:path'
import postcss from 'postcss'
import tailwind from '@tailwindcss/postcss'
import { chromium, type Locator, type Page } from 'playwright-core'

const local = (path: string) => fileURLToPath(new URL('../' + path, import.meta.url))
const bundle = await Bun.build({
  entrypoints: [local('apps/web/app/lib/__tests__/browser/social_discovery.tsx')],
  target: 'browser',
  external: ['/fonts/*'],
  define: { 'process.env.NODE_ENV': '"production"', 'process.env': '{}' },
})
if (!bundle.success) throw new AggregateError(bundle.logs, 'Social discovery fixture')
const js = await bundle.outputs.find(item => item.path.endsWith('.js'))!.text()
const styles = local('apps/web/app/globals.css')
const { css } = await postcss([tailwind({ base: local('apps/web') })]).process(
  await Bun.file(styles).text(),
  { from: styles }
)
const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_PATH })
const snapshots = process.env.RCHAT_DISCOVERY_SHOTS
const settle = async (page: Page) =>
  page.evaluate(
    () =>
      new Promise<void>(resolve =>
        requestAnimationFrame(() => requestAnimationFrame(() => resolve()))
      )
  )
async function panel(page: Page, box: Locator, name: string) {
  await box.waitFor()
  await settle(page)
  const bounds = await box.evaluate(el => {
    const r = el.getBoundingClientRect()
    return {
      left: r.left,
      right: r.right,
      top: r.top,
      bottom: r.bottom,
      height: r.height,
      width: r.width,
      scroll: el.scrollWidth - el.clientWidth,
    }
  })
  const { width, height } = page.viewportSize()!
  if (snapshots)
    await page.screenshot({ path: join(snapshots, name + '.png'), animations: 'disabled' })
  const detail = name + ' ' + JSON.stringify(bounds)
  console.log(detail)
  assert(
    bounds.left >= -1 &&
      bounds.top >= -1 &&
      bounds.right <= width + 1 &&
      bounds.bottom <= height + 1,
    detail
  )
  assert(
    bounds.width >= Math.min(260, width - 40) && bounds.height >= 110 && bounds.scroll <= 1,
    detail
  )
}
try {
  for (const [width, height, scale] of [
    [1280, 816, 1],
    [390, 844, 1],
    [320, 640, 1],
    [768, 800, 2],
  ] as const) {
    const page = await browser.newPage({
      viewport: { width, height },
      hasTouch: width < 500,
      reducedMotion: 'reduce',
    })
    try {
      page.setDefaultTimeout(4000)
      const errors: string[] = []
      page.on('pageerror', e => {
        errors.push(e.message)
        console.error(e.message, e.stack?.slice(0, 490))
      })
      await page.route('**/*', async route => {
        const url = new URL(route.request().url())
        if (url.origin !== 'https://garden.test') return route.abort()
        if (url.pathname === '/bundle.js')
          return route.fulfill({ body: js, contentType: 'application/javascript' })
        if (/^\/wasm\/rchat_wasm(?:_bg\.wasm|(?:_js)?\.js)$/.test(url.pathname))
          return route.fulfill({
            path: local('apps/web/public' + url.pathname),
            contentType: url.pathname.endsWith('.wasm')
              ? 'application/wasm'
              : 'application/javascript',
          })
        if (url.pathname !== '/')
          return route.fulfill({ status: 404, json: { error: 'Unavailable' } })
        return route.fulfill({
          contentType: 'text/html',
          body:
            '<!doctype html><html lang="en" data-theme="' +
            (width === 390 ? 'light' : 'dark') +
            '"><meta name="viewport" content="width=device-width"><style>' +
            css +
            '\nhtml{font-size:' +
            scale * 100 +
            '%}main{padding:12vh 5vw}</style><body><script type="module" src="/bundle.js"></script></body></html>',
        })
      })
      await page.goto('https://garden.test/', { timeout: 20000 })
      const opener = page.getByRole('button', { name: 'Mira Torres' })
      await opener.focus()
      await opener.press('Enter')
      const dialog = page.getByRole('dialog')
      await page.getByRole('button', { name: 'View full profile' }).waitFor()
      await page.getByText('Add friend', { exact: true }).waitFor()
      await panel(page, dialog, 'popover-' + width)
      await page.getByRole('button', { name: 'View full profile' }).click()
      await page.getByRole('heading', { name: 'Profile', exact: true }).waitFor()
      await page.getByText('Add friend', { exact: true }).waitFor()
      await panel(page, dialog, 'profile-' + width)
      await page.keyboard.press('Escape')
      await dialog.waitFor({ state: 'hidden' })
      await settle(page)
      assert(await opener.evaluate(el => document.activeElement === el), 'Profile focus return')
      await page.getByRole('button', { name: 'Commands' }).click()
      const combo = page.getByRole('combobox', { name: 'Search or run a command' })
      await combo.fill('mail')
      await page
        .getByRole('option', { name: /Open Letters/i })
        .first()
        .waitFor()
      await panel(page, dialog, 'palette-' + width)
      await combo.press('ArrowDown')
      await settle(page)
      assert(
        await combo.evaluate(
          el =>
            document.activeElement === el &&
            !!document.getElementById(el.getAttribute('aria-activedescendant') ?? '')
        ),
        'Palette keyboard selection'
      )
      await combo.fill('compose')
      await page
        .getByRole('option', { name: /New letter/i })
        .first()
        .click()
      await page.locator('body[data-destination="compose"]').waitFor()
      await dialog.waitFor({ state: 'hidden' })
      for (const [query, title, expected] of [
        ['timeline', /Following feed/i, 'following'],
        ['my posts', /My posts/i, 'mine'],
        ['mailbox', /Open Letters/i, 'letters'],
      ] as const) {
        await page.getByRole('button', { name: 'Commands' }).click()
        await combo.fill(query)
        await page.getByRole('option', { name: title }).first().click()
        await page.locator('body[data-destination="' + expected + '"]').waitFor()
        await dialog.waitFor({ state: 'hidden' })
      }
      await page.getByRole('button', { name: 'Commands' }).click()
      await combo.focus()
      await page.keyboard.press('Escape')
      await dialog.waitFor({ state: 'hidden' })
      await page.getByRole('button', { name: 'Settings', exact: true }).click()
      await panel(page, dialog, 'settings-' + width)
      await page.keyboard.press('Escape')
      await dialog.waitFor({ state: 'hidden' })
      assert.deepEqual(errors, [])
    } finally {
      await page.close()
    }
  }
} finally {
  await browser.close()
}
