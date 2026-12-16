import assert from 'node:assert/strict'
import { fileURLToPath } from 'node:url'
import { chromium } from 'playwright-core'

const entry = fileURLToPath(
  new URL('../../apps/web/app/lib/__tests__/browser/fx.tsx', import.meta.url)
)
const bundle = await Bun.build({
  entrypoints: [entry],
  target: 'browser',
  external: ['/fonts/*'],
  define: { 'process.env.NODE_ENV': '"production"', 'process.env': '{}' },
})
if (!bundle.success) throw new AggregateError(bundle.logs, 'Cannot build effects fixture')
const js = await bundle.outputs.find(item => item.path.endsWith('.js'))!.text()
const css = await Promise.all(
  bundle.outputs.filter(item => item.path.endsWith('.css')).map(item => item.text())
)
const html = `<!doctype html>
<meta name="viewport" content="width=device-width,initial-scale=1">
<style>
${css.join('\n')}
:root { --color-primary: #1761ad; --color-on-surface: #273747; }
[data-fx-area] { position: relative; height: 260px; max-width: 500px; }
[data-fx-layer] { position: absolute; inset: 0; overflow: hidden; pointer-events: none; }
[data-fx-layer] canvas { width: 100%; height: 100%; }
</style>
<body><script type="module" src="/fixture.js"></script></body>`

const browser = await chromium.launch()
try {
  for (const touch of [false, true]) {
    const page = await browser.newPage({
      hasTouch: touch,
      viewport: touch ? { width: 390, height: 844 } : { width: 1280, height: 800 },
    })
    const errors: string[] = []
    page.on('pageerror', error => errors.push(error.message))
    await page.addInitScript(() => {
      localStorage.setItem('rchat_style_opts', JSON.stringify({ v: 1, aprilFools: false }))
    })
    page.setDefaultTimeout(6000)
    await page.route('**/*', route => {
      const { pathname } = new URL(route.request().url())
      if (pathname === '/') return route.fulfill({ contentType: 'text/html', body: html })
      if (pathname === '/fixture.js')
        return route.fulfill({ contentType: 'application/javascript', body: js })
      if (/^\/wasm\/rchat_wasm(?:_bg\.wasm|(?:_js)?\.js)$/.test(pathname))
        return route.fulfill({
          path: fileURLToPath(new URL('../../apps/web/public' + pathname, import.meta.url)),
          contentType: pathname.endsWith('.wasm') ? 'application/wasm' : 'application/javascript',
        })
      return route.abort()
    })
    await page.goto('https://effects.test/')
    const button = (name: string) => page.getByRole('button', { name, exact: true })
    const style = () => page.locator('html').getAttribute('data-style')
    const canvas = page.locator('[data-fx-layer] canvas')
    const ready = (area: string) =>
      page.locator(`[data-registered="${area}"]`).waitFor({ state: 'attached' })
    const idle = () => canvas.waitFor({ state: 'detached' })
    const query = page.getByLabel('Query')
    const enter = async (text: string) => {
      await query.fill(text)
      await query.press('Enter')
      return page.locator('[data-query-result]').textContent()
    }
    const code = async () => {
      for (const key of [
        'ArrowUp',
        'ArrowUp',
        'ArrowDown',
        'ArrowDown',
        'ArrowLeft',
        'ArrowRight',
        'ArrowLeft',
        'ArrowRight',
        'b',
        'a',
      ])
        await page.keyboard.press(key)
    }
    await ready('list')
    assert.equal(await page.locator('[data-hidden-actions]').textContent(), '0')
    assert.equal(await enter('#credits'), 'none')
    await query.focus()
    await code()
    assert.equal(await style(), 'standard')
    await page.getByRole('tab').focus()
    await code()
    assert.equal(await style(), 'standard')
    if (touch) assert.equal(await enter('up up down down left right left right b a'), 'matched')
    else {
      await button('Logo').focus()
      await code()
    }
    await button('Keep it').waitFor()
    assert.equal(await style(), 'vintage')
    await page.keyboard.press('Escape')
    assert.equal(await style(), 'standard')
    assert.equal(await page.evaluate(() => localStorage.getItem('rchat_style')), null)

    for (let i = 0; i < 7; i++) await button('Logo').click()
    await page.getByText('Thanks to everyone who runs an instance.').waitFor()
    await page.keyboard.press('Escape')
    await page.getByRole('dialog').waitFor({ state: 'detached' })
    await button('Acknowledge').click()
    await canvas.waitFor()
    assert.equal(await canvas.evaluate(el => el.getAttribute('aria-hidden')), 'true')
    await page.getByLabel('Message').focus()
    await idle()
    await button('Rain').click()
    await canvas.waitFor()
    await button('Share').click()
    await idle()
    assert.equal(await enter('credits'), 'none')
    await button('Share').click()
    assert.equal(await enter('1999'), 'matched')
    await button('Change view').click()
    await ready('home')
    await page.getByText("Party like it's 1999").waitFor()
    await page.getByText('Web buttons').waitFor()
    await button('Toggle effects').click()
    assert.equal(await enter('credits'), 'none')
    await button('Toggle effects').click()
    await button('Settings').click()
    await page.getByRole('dialog', { name: 'Fun effects' }).waitFor()
    await page.getByRole('radio', { name: 'Vintage', exact: true }).click()
    assert.equal(await style(), 'vintage')
    await page.keyboard.press('Escape')
    await button('Rain').click()
    await canvas.waitFor()
    await button('End session').click()
    await idle()
    await page.getByText('Waiting for controls').waitFor()
    assert.deepEqual(errors, [])
    await page.close()
  }
} finally {
  await browser.close()
}
