import assert from 'node:assert/strict'
import { fileURLToPath } from 'node:url'
import { chromium } from 'playwright-core'

const entry = fileURLToPath(
  new URL('../apps/web/app/lib/__tests__/browser/gif_picker.tsx', import.meta.url)
)
const bundle = await Bun.build({
  entrypoints: [entry],
  target: 'browser',
  define: { 'process.env.NODE_ENV': '"production"', 'process.env': '{}' },
})
if (!bundle.success) throw new AggregateError(bundle.logs, 'Cannot build GIF picker fixture')
const js = await bundle.outputs[0].text()
const gif = Buffer.from([
  ...new TextEncoder().encode('GIF89a'),
  1, 0, 1, 0, 0x80, 0, 0, 0, 0, 0, 255, 255, 255,
  0x2c, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 2, 0x44, 1, 0, 0x3b,
])
const browser = await chromium.launch()
try {
  for (const hasTouch of [false, true]) {
    const page = await browser.newPage({
      hasTouch,
      viewport: hasTouch ? { width: 390, height: 844 } : { width: 1280, height: 800 },
    })
    page.setDefaultTimeout(7000)
    const requests: string[] = []
    const errors: Error[] = []
    page.on('pageerror', error => errors.push(error))
    await page.route('**/*', route => {
      const url = new URL(route.request().url())
      if (url.pathname === '/')
        return route.fulfill({
          contentType: 'text/html',
          body: '<style>.hidden {display:none}</style><body><script type="module" src="/fixture.js"></script></body>',
        })
      if (url.pathname === '/fixture.js')
        return route.fulfill({ contentType: 'application/javascript', body: js })
      requests.push(url.href)
      return route.abort()
    })
    await page.goto('https://picker.test/')
    const click = (name: string) => page.getByRole('button', { name, exact: true }).click()
    const queries = () => page.locator('body').getAttribute('data-queries')
    await click('Open GIFs')
    const search = page.getByRole('searchbox', { name: 'Search my GIFs' })
    const afterSave = hasTouch ? page.getByRole('button', { name: 'Import GIFs' }) : search
    await search.waitFor()
    if (hasTouch) assert.equal(await search.evaluate(el => el === document.activeElement), false)
    await page.locator('input[type=file]').setInputFiles([
      { name: 'Private-dance.gif', mimeType: 'image/gif', buffer: gif },
      { name: 'duplicate.gif', mimeType: 'image/gif', buffer: gif },
      { name: 'bad.gif', mimeType: 'image/gif', buffer: Buffer.from('no') },
    ])
    await page.getByText('Imported 1 GIF. 1 already in My GIFs. Skipped 1.').waitFor()
    assert.equal(await page.locator('output').textContent(), '')
    await search.fill('private')
    await click('Manage Private dance')
    await page.getByRole('switch', { name: 'Favorite' }).click()
    await page.getByLabel('Search name').fill('Hello')
    await click('Save')
    await page.getByText('No GIFs match this search.').waitFor()
    assert.equal(await afterSave.evaluate(el => el === document.activeElement), true)
    await click('Show all GIFs')
    await page.getByRole('radio', { name: 'Favorites' }).click()
    await click('Attach Hello')
    await page.getByText('animation.gif', { exact: true }).waitFor()
    assert.equal(await queries(), null)
    await page.reload()
    await click('Open GIFs')
    await page.getByRole('radio', { name: 'Recent' }).click()
    await page.getByRole('button', { name: 'Attach Hello' }).waitFor()
    await search.fill('private phrase')
    await click('Online')
    assert.equal(await page.getByRole('searchbox').inputValue(), '')
    await page.getByText('No GIFs match that.').waitFor()
    assert.equal(await queries(), '[""]')
    await page.getByRole('searchbox').fill('cats')
    await page.waitForFunction(() => document.body.dataset.queries === '["","cats"]')
    await click('My GIFs')
    await click('Clear My GIFs')
    await page.keyboard.press('Escape')
    await page.getByRole('button', { name: 'Attach Hello' }).waitFor()
    await click('Clear My GIFs')
    await page.getByText('Clear My GIFs?', { exact: true }).waitFor()
    await click('Clear My GIFs')
    await page.getByText('Keep your GIFs on this device').waitFor()
    assert.equal(await afterSave.evaluate(el => el === document.activeElement), true)
    assert.deepEqual(requests, [])
    assert.deepEqual(errors, [])
    await page.close()
  }
} finally {
  await browser.close()
}
