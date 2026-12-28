// Exercise the login page in a fresh browser context for each host. Native hosts
// set the same marker before the first script as the Tauri window does.
import assert from 'node:assert/strict'
import { chromium, firefox, webkit } from 'playwright-core'

const site = new URL(process.argv[2])
assert(site.hostname === '127.0.0.1' && site.protocol === 'http:')
const ios =
  'Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 Mobile/15E148'
const safari = ios + ' Safari/604.1'
const android =
  'Mozilla/5.0 (Linux; Android 15) AppleWebKit/537.36 Chrome/130.0 Mobile Safari/537.36'
const scenarios = [
  { name: 'iOS app', ua: ios, os: 'ios' },
  { name: 'iOS app with browser UA', ua: safari, os: 'ios' },
  { name: 'Android app', ua: android, os: 'android' },
  { name: 'desktop app', ua: safari, os: 'macos' },
  { name: 'iOS installed', ua: safari, home: true },
  { name: 'Android installed', ua: android, standalone: true },
  { name: 'Safari', ua: safari, hint: true },
  { name: 'iPad desktop mode', ua: 'Mozilla/5.0 (Macintosh) Safari/605.1', hint: true },
  { name: 'Android browser', ua: android },
] as const

for (const [name, engine] of Object.entries({ chromium, webkit, firefox })) {
  if (process.env.ENGINE && process.env.ENGINE !== name) continue
  const browser = await engine.launch({ executablePath: process.env[name.toUpperCase() + '_PATH'] })
  try {
    for (const scenario of scenarios) {
      const page = await browser.newPage({
        viewport: { width: 320, height: 568 },
        userAgent: scenario.ua,
        hasTouch: true,
        isMobile: engine !== firefox,
        serviceWorkers: 'block',
      })
      const tag = name + ' ' + scenario.name
      const errors: string[] = []
      page.on('pageerror', error => errors.push(error.message))
      await page.addInitScript(s => {
        if ('os' in s)
          Object.defineProperty(window, '__RCHAT_DESKTOP__', {
            value: Object.freeze({ os: s.os, version: '1.2.3' }),
          })
        Object.defineProperty(navigator, 'maxTouchPoints', { value: 5 })
        Object.defineProperty(navigator, 'standalone', { value: 'home' in s })
        if ('standalone' in s) {
          const query = window.matchMedia.bind(window)
          window.matchMedia = q => query(q.includes('display-mode: standalone') ? 'all' : q)
        }
      }, scenario)
      await page.goto(new URL('/login/', site).href)
      await page.locator('main input').first().waitFor()
      await page.evaluate(async () => {
        await document.fonts.ready
        await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))
      })
      const hint = page.getByText('Add to Home Screen', { exact: false })
      const button = page.getByRole('button', { name: 'Install app' })
      const available = !('os' in scenario || 'home' in scenario || 'standalone' in scenario)
      if ('hint' in scenario) await hint.waitFor()
      assert.equal(await hint.isVisible(), 'hint' in scenario, tag)
      assert.equal(await button.isVisible(), false, tag)
      const handled = await page.evaluate(() => {
        const event = Object.assign(new Event('beforeinstallprompt', { cancelable: true }), {
          prompt: async () => document.documentElement.setAttribute('data-prompted', '1'),
        })
        return !window.dispatchEvent(event)
      })
      assert.equal(handled, available, tag)
      if (available) {
        await button.waitFor()
        assert.equal(await hint.isVisible(), false, tag)
        if ('hint' in scenario) {
          await page.evaluate(() => window.dispatchEvent(new Event('appinstalled')))
        } else {
          await button.click()
          assert.equal(await page.locator('html').getAttribute('data-prompted'), '1', tag)
        }
        await button.waitFor({ state: 'detached' })
      }
      assert.equal(await button.isVisible(), false, tag)
      assert.equal(await hint.isVisible(), false, tag)
      assert.deepEqual(errors, [], tag)
      assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1), tag)
      await page.close()
      console.log(tag, 'passed')
    }
  } finally {
    await browser.close()
  }
}
