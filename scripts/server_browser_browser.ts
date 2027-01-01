// Run with bun scripts/server_browser_browser.ts and Playwright Chromium installed. Renders the
// joined-server browser, its cards and the card editor from seeded account state on a desktop
// and a phone, in the dark and the light theme, and fails on the faults the layout audit finds
// (lib/layout_check.ts, lib/layout_audit.ts) and on page errors.
import assert from 'node:assert/strict'
import { fileURLToPath } from 'node:url'
import postcss from 'postcss'
import tailwind from '@tailwindcss/postcss'
import { chromium } from 'playwright-core'
import { auditIssues, describeAudit } from '../apps/web/app/lib/layout_audit'
import { describeIssue, layoutIssues } from '../apps/web/app/lib/layout_check'
import { measure, settlePanels } from './layout_audit_measure'

const local = (path: string) => fileURLToPath(new URL('../' + path, import.meta.url))
const bundle = await Bun.build({
  entrypoints: [local('apps/web/app/lib/__tests__/browser/server_browser.tsx')],
  target: 'browser',
  external: ['/fonts/*'],
  define: { 'process.env.NODE_ENV': '"production"', 'process.env': '{}' },
})
if (!bundle.success) throw new AggregateError(bundle.logs, 'Cannot build the browser fixture')
const js = await bundle.outputs.find(item => item.path.endsWith('.js'))!.text()
const own = await Promise.all(
  bundle.outputs.filter(item => item.path.endsWith('.css')).map(item => item.text())
)
const stylePath = local('apps/web/app/globals.css')
const { css } = await postcss([tailwind({ base: local('apps/web') })]).process(
  await Bun.file(stylePath).text(),
  { from: stylePath }
)
const shots = process.env.SHOTS
const browser = await chromium.launch()
let faults = 0
try {
  for (const viewport of [
    { width: 1280, height: 800 },
    { width: 390, height: 844 },
  ]) {
    for (const theme of ['dark', 'light'] as const) {
      const touch = viewport.width < 500
      const page = await browser.newPage({
        viewport,
        colorScheme: theme,
        hasTouch: touch,
        isMobile: touch,
      })
      const errors: string[] = []
      page.on('pageerror', error => errors.push(error.message))
      await page.addInitScript(theme => localStorage.setItem('rchat_theme', theme), theme)
      await page.route('**/*', async route => {
        const url = new URL(route.request().url())
        if (/^\/wasm\/rchat_wasm(?:_bg\.wasm|(?:_js)?\.js)$/.test(url.pathname))
          return route.fulfill({
            path: local('apps/web/public' + url.pathname),
            contentType: url.pathname.endsWith('.wasm')
              ? 'application/wasm'
              : 'application/javascript',
          })
        if (url.pathname === '/bundle.js')
          return route.fulfill({ contentType: 'application/javascript; charset=utf-8', body: js })
        if (url.pathname !== '/') return route.abort()
        await route.fulfill({
          contentType: 'text/html',
          body: `<html data-theme="${theme}"><meta name="viewport" content="width=device-width"><style>${css}\n${own.join('\n')}</style><body><script type="module" src="/bundle.js"></script></body></html>`,
        })
      })
      await page.goto('https://shown.test/')
      const browserPane = page.getByRole('region', { name: 'Server browser' })
      const editor = page.getByRole('region', { name: 'Server preview editor' })
      await browserPane.locator('button[data-server-card]').first().waitFor()
      await editor.getByText('Also show on invites').first().waitFor()
      const cards = browserPane.locator('button[data-server-card]')
      assert.equal(await cards.count(), 4)
      const first = browserPane.locator('li').filter({ hasText: 'Garden club' })
      for (const text of ['Seeds', 'Plant swap on the first Saturday of the month', 'seed-swap'])
        await first.getByText(text, { exact: false }).first().waitFor()
      const tag = `${viewport.width}x${viewport.height} ${theme}`
      const scenes: [string, () => Promise<void>][] = [
        ['cards', async () => {}],
        [
          'filters',
          async () => {
            const filters = browserPane.getByRole('button', { name: /^Filters/ })
            if (touch) await filters.tap()
            else await filters.click()
          },
        ],
        [
          'card menu',
          async () => {
            const more = first.getByRole('button', { name: /^Actions for/ })
            if (touch) await more.tap()
            else await more.click()
            await page.getByRole('menu').first().waitFor()
          },
        ],
      ]
      for (const [name, open] of scenes) {
        await open()
        await settlePanels(page)
        const m = await measure(page)
        const found = [
          ...layoutIssues(m.layout, m.frame).map(describeIssue),
          ...auditIssues(m.audit).map(describeAudit),
        ]
        faults += found.length
        console.log(
          `${found.length ? 'FAIL' : 'ok  '} ${tag} ${name}${found.map(x => `\n     ${x}`).join('')}`
        )
        if (shots)
          await page.screenshot({
            path: `${shots}/${tag.replace(' ', '-')}-${name.replace(' ', '-')}.png`,
            fullPage: name !== 'card menu',
          })
        if (name === 'card menu') {
          // The pointer can open a submenu as the card menu appears beneath it.
          const levels = await page.getByRole('menu').all()
          for (const level of levels.reverse()) {
            await page.keyboard.press('Escape')
            await level.waitFor({ state: 'detached' })
          }
        } else await page.keyboard.press('Escape')
      }
      const toggleStreamer = () =>
        page.evaluate(() => document.dispatchEvent(new Event('toggle-streamer-mode')))
      const note = editor.getByRole('textbox', { name: 'Note', exact: true })
      const save = editor.getByRole('button', { name: 'Save changes' })
      const original = await note.inputValue()
      const draft = 'Bring extra pots'
      await note.fill(draft)
      assert(await save.isEnabled())
      await toggleStreamer()
      await editor.getByText('Previews are hidden in streamer mode.').waitFor()
      assert.equal(await editor.locator('input, select').count(), 0)
      assert(!(await editor.textContent())?.includes(draft))
      assert(await save.isDisabled())
      await toggleStreamer()
      assert.equal(await note.inputValue(), draft)
      assert(await save.isEnabled())
      await editor.getByRole('button', { name: 'Reset', exact: true }).click()
      assert.equal(await note.inputValue(), original)
      await save.waitFor({ state: 'detached' })
      if (!touch && theme === 'dark') {
        // Exercise the windowed path across column changes, including the
        // jump to an unmounted last row and a return to the first row.
        await page.goto('https://shown.test/?large')
        const port = page.locator('[data-browser-scroll]')
        await port.evaluate(el => {
          el.style.height = '600px'
        })
        const card = (i: number) => port.locator(`button[data-server-card="${i}"]`)
        await card(0).waitFor()
        await card(0).press('End')
        await card(499).waitFor()
        assert((await cards.count()) < 60)
        await page.setViewportSize({ width: 390, height: 844 })
        const middle = async () => {
          await port.evaluate(async el => {
            // Wait for ResizeObserver and the following frame to set spacer heights.
            await new Promise<void>(r =>
              requestAnimationFrame(() =>
                requestAnimationFrame(() => requestAnimationFrame(() => r()))
              )
            )
            el.scrollTop = el.scrollHeight / 2
          })
          await page.waitForFunction(
            () =>
              Array.from(document.querySelectorAll('[data-server-card]')).some(el => {
                const i = Number(el.getAttribute('data-server-card'))
                return i > 200 && i < 300
              }),
            undefined,
            { timeout: 5000 }
          )
        }
        await middle()
        await page.setViewportSize(viewport)
        await middle()
        await cards.first().press('Home')
        await card(0).waitFor()
        assert((await cards.count()) < 60)
        console.log('Windowed grid of 500 servers passed resize, scroll and keyboard checks')
      }
      assert.deepEqual(errors, [])
      await page.close()
    }
  }
} finally {
  await browser.close()
}
console.log(faults ? `${faults} layout faults` : 'No layout faults.')
process.exit(faults ? 1 : 0)
