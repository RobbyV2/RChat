// bun scripts/text_assist_browser.ts uses the hosted DM composer with local delivery stubs.
// BROWSER selects chromium, firefox or webkit. BROWSER_PATH can name an installed binary.
import assert from 'node:assert/strict'
import { fileURLToPath } from 'node:url'
import { chromium, firefox, webkit } from 'playwright-core'
import postcss from 'postcss'
import tailwind from '@tailwindcss/postcss'
import { browserFixture } from './browser_fixture'

const base = fileURLToPath(new URL('../apps/web', import.meta.url))
const from = base + '/app/globals.css'
const { css } = await postcss([tailwind({ base })]).process(await Bun.file(from).text(), { from })
const js = await browserFixture('gif_picker')
const name = process.env.BROWSER ?? 'chromium'
assert(name === 'chromium' || name === 'firefox' || name === 'webkit')
const browser = await { chromium, firefox, webkit }[name].launch({
  executablePath: process.env.BROWSER_PATH ?? process.env[name.toUpperCase() + '_PATH'],
})
try {
  for (const fallback of [false, true]) {
    const page = await browser.newPage({ viewport: { width: 1024, height: 760 } })
    page.setDefaultTimeout(7000)
    const errors: string[] = []
    page.on('pageerror', e => errors.push(e.message))
    if (fallback) {
      await page.addInitScript(() => {
        const supports = CSS.supports.bind(CSS)
        CSS.supports = (name: string, value?: string) =>
          name !== 'field-sizing' && (value === undefined ? supports(name) : supports(name, value))
      })
    }
    await page.route('**/*', route => {
      const url = new URL(route.request().url())
      if (url.origin !== 'https://composer.test') return route.abort()
      if (url.pathname === '/') {
        const override = fallback ? 'textarea { field-sizing: fixed !important }' : ''
        return route.fulfill({
          contentType: 'text/html',
          body: `<!doctype html><meta name="viewport" content="width=device-width"><style>${css}${override}</style><body><script type="module" src="/fixture.js"></script>`,
        })
      }
      if (url.pathname === '/fixture.js')
        return route.fulfill({ contentType: 'application/javascript', body: js })
      if (/^\/wasm\/rchat_wasm(?:_bg\.wasm|(?:_js)?\.js)$/.test(url.pathname))
        return route.fulfill({
          path: base + '/public' + url.pathname,
          contentType: url.pathname.endsWith('.wasm')
            ? 'application/wasm'
            : 'application/javascript',
        })
      return route.abort()
    })
    await page.goto('https://composer.test/')
    const field = page.locator('textarea[data-composer=hosted]')
    const height = async () => {
      await page.evaluate(
        () =>
          new Promise<void>(done =>
            requestAnimationFrame(() => requestAnimationFrame(() => done()))
          )
      )
      return field.evaluate(el => el.clientHeight)
    }
    await field.focus()
    const one = await height()
    const native = await field.evaluate(el => {
      const get = Object.getOwnPropertyDescriptor(Element.prototype, 'scrollHeight')!.get!
      let reads = 0
      Object.defineProperty(el, 'scrollHeight', {
        get() {
          el.dataset.heightReads = String(++reads)
          return get.call(el)
        },
      })
      return CSS.supports('field-sizing', 'content')
    })
    await field.press('x')
    await field.press('Backspace')
    assert.equal(await field.inputValue(), '')
    assert.equal(await height(), one)
    assert.equal(Number(await field.getAttribute('data-height-reads')) === 0, native)
    await field.fill('one\n')
    const two = await height()
    assert(two > one)
    await field.fill('one\n\n')
    assert.equal(await height(), two + (two - one))
    await page.keyboard.insertText('third')
    assert.equal(await field.inputValue(), 'one\n\nthird')
    await field.fill('word '.repeat(40))
    const wide = await height()
    await page.setViewportSize({ width: 390, height: 760 })
    const narrow = await height()
    assert(narrow > wide)
    assert.equal(await field.evaluate(el => el.scrollHeight), narrow)
    await page.setViewportSize({ width: 1024, height: 760 })
    assert.equal(await height(), wide)
    await field.selectText()
    await page.keyboard.insertText('line\n'.repeat(18))
    assert.equal(await height(), 160)
    assert(await field.evaluate(el => el.scrollHeight > el.clientHeight))
    for (const [zoom, limit] of [
      [0.8, 128],
      [1.25, 160],
      [1, 160],
    ]) {
      await page.evaluate(
        z => document.documentElement.style.setProperty('--app-zoom', String(z)),
        zoom
      )
      assert.equal(await height(), limit)
    }
    await field.fill('draft')
    assert.equal(await height(), one)
    await field.dispatchEvent('keydown', { key: 'Enter', isComposing: true })
    assert.equal(await field.inputValue(), 'draft')
    assert.equal(await page.locator('body').getAttribute('data-sent'), null)
    await field.evaluate(el => {
      el.style.height = '90px'
    })
    await field.press('x')
    assert.equal(await height(), 90)
    assert(await field.evaluate(el => el === document.activeElement))
    assert.deepEqual(errors, [])
    console.log(name, native ? 'native' : 'fallback', { one, two, wide, narrow })
    await page.close()
  }
} finally {
  await browser.close()
}
