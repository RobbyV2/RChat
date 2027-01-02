// Run against an isolated RChat site with registration, Letters, Feed and P2P enabled.
// bun scripts/home_actions_browser.ts http://127.0.0.1:PORT/
import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { chromium, firefox, webkit } from 'playwright-core'

const site = new URL(process.argv[2])
assert(
  site.origin === 'http://127.0.0.1:' + site.port && site.href === site.origin + '/',
  'Use an isolated local RChat instance.'
)
const engines = { chromium, webkit, firefox }
const frames = [
  { width: 1280, height: 800, zoom: 1, saved: 'dark' },
  { width: 1600, height: 900, zoom: 1, saved: 'light' },
  { width: 375, height: 667, zoom: 1, saved: null },
  { width: 320, height: 568, zoom: 1, saved: 'light' },
  { width: 320, height: 568, zoom: 2, saved: 'black' },
]

for (const [name, engine] of Object.entries(engines)) {
  if (process.env.ENGINE && process.env.ENGINE !== name) continue
  const response = await fetch(new URL('/api/v1/auth/register', site), {
    method: 'POST',
    redirect: 'error',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({
      username: 'Home' + randomUUID().slice(0, 8),
      password: randomUUID(),
      avatar_kind: 'identicon',
    }),
  })
  assert(response.ok, 'Registration failed with HTTP ' + response.status)
  const { token } = (await response.json()) as { token: string }
  const browser = await engine.launch({ executablePath: process.env[name.toUpperCase() + '_PATH'] })
  try {
    const login = await browser.newPage({ serviceWorkers: 'block' })
    await login.goto(new URL('/login/', site).href)
    await login.getByRole('textbox', { name: 'Username' }).waitFor()
    const panels = await login.locator('main .app-frame').evaluateAll(frames =>
      frames.map(frame => {
        const style = getComputedStyle(frame)
        return [style.backgroundColor, style.boxShadow]
      })
    )
    assert(panels.length >= 2, 'The login and instance panels each need a frame')
    for (const [fill, shadow] of panels.slice(0, 2)) {
      assert.equal(fill, 'rgb(0, 0, 0)')
      assert.match(shadow, /inset/)
    }
    await login.close()
    for (const { width, height, zoom, saved } of frames) {
      const phone = width < 600
      const page = await browser.newPage({
        viewport: { width, height },
        isMobile: phone && engine !== firefox,
        hasTouch: phone,
        colorScheme: saved === 'light' ? 'dark' : 'light',
        serviceWorkers: 'block',
      })
      page.setDefaultTimeout(30000)
      const errors: string[] = []
      page.on('pageerror', error => errors.push(error.name))
      await page.addInitScript(
        ({ token, zoom, saved }) => {
          localStorage.setItem('rchat_token', token)
          if (saved) localStorage.setItem('rchat_theme', saved)
          localStorage.setItem('rchat_display', JSON.stringify({ v: 1, zoom }))
        },
        { token, zoom, saved }
      )
      await page.goto(site.href, { waitUntil: 'domcontentloaded' })
      const home = page.locator('main[data-home]')
      const quick = home.getByRole('group', { name: 'Start or open' })
      const more = quick.getByRole('button', { name: 'More actions' })
      await more.waitFor()
      assert.equal(await page.locator('html').getAttribute('data-theme'), saved ?? 'black')
      assert.equal(await page.evaluate(() => localStorage.getItem('rchat_theme')), saved)
      await home.getByRole('group', { name: 'Get started' }).waitFor()
      await home.getByRole('group', { name: 'Set up P2P' }).waitFor()
      await page.evaluate(async () => {
        await document.fonts.ready
        await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))
      })
      const check = await home.evaluate(root => {
        const size = parseFloat(getComputedStyle(document.documentElement).fontSize)
        const grids = [...root.querySelectorAll<HTMLElement>('.action-grid')].map(grid => {
          const bounds = grid.getBoundingClientRect()
          const rows = [...grid.querySelectorAll('button')].map(button => {
            const { x, right, y, width, height } = button.getBoundingClientRect()
            const css = getComputedStyle(button)
            const inset = parseFloat(css.borderTopWidth)
            const [rx, ry = rx] = css.borderTopLeftRadius.split(' ').map(parseFloat)
            return {
              x,
              right,
              y,
              width,
              height,
              face: height - 2 * inset,
              rx,
              ry: ry - inset,
              overflow: button.scrollWidth - button.clientWidth,
            }
          })
          return {
            label: grid.getAttribute('aria-label'),
            rows,
            x: bounds.left,
            right: bounds.right,
          }
        })
        return { size, grids, overflow: root.scrollWidth - root.clientWidth }
      })
      const context = JSON.stringify({ name, width, zoom, check })
      assert(Math.abs(check.size - zoom * 16) <= 0.5, context)
      assert(check.overflow <= 1, context)
      const actions = (label: string) => check.grids.find(g => g.label === label)?.rows ?? []
      const row = actions('Start or open')
      assert.equal(row.length, 4, context)
      assert.equal(actions('Get started').length, 3, context)
      assert(actions('Set up P2P').length >= 1, context)
      for (const grid of check.grids) {
        for (const r of grid.rows) {
          assert(r.overflow <= 1, context)
          if (phone) assert(r.height >= 43.5 && r.width >= 43.5, context)
          else assert(r.height >= 24 && r.height <= 32 && r.width <= 144, context)
          if (zoom === 1) {
            assert(Math.abs(r.face - 28) <= 1, context)
            assert(Math.abs(r.face / 2 - r.rx) <= 1 && Math.abs(r.rx - r.ry) <= 1, context)
          }
          assert(r.x >= grid.x - 1 && r.right <= grid.right + 1, context)
          assert(Math.abs(r.height - grid.rows[0].height) <= 1, context)
          assert(Math.abs(r.width - grid.rows[0].width) <= 1, context)
        }
      }
      if (phone && zoom === 1) {
        assert(row[0].x === row[2].x && row[1].x === row[3].x, context)
        assert(row[0].y === row[1].y && row[2].y === row[3].y && row[2].y > row[0].y, context)
      }
      assert.equal(await more.getAttribute('aria-expanded'), 'false')
      const browse = home.getByRole('button', { name: 'Browse servers' })
      assert(!(await browse.isVisible()))
      await more.click()
      await browse.waitFor()
      await more.click()
      await quick.getByRole('button', { name: 'Message someone' }).click()
      await home.getByLabel('Username', { exact: true }).press('Escape')
      const profile = quick.getByRole('button', { name: 'Profile', exact: true })
      if (phone) await profile.tap()
      else await profile.press('Enter')
      await page.getByRole('dialog').last().waitFor()
      assert.deepEqual(errors, [])
      console.log(name, width, zoom, 'Home actions passed')
      await page.close()
    }
  } finally {
    await browser.close()
  }
}
