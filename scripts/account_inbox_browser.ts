// Run with bun scripts/account_inbox_browser.ts and Playwright Chromium installed.
import assert from 'node:assert/strict'
import { fileURLToPath } from 'node:url'
import postcss from 'postcss'
import tailwind from '@tailwindcss/postcss'
import { apiTail } from '../apps/web/app/lib/api_version'
import { chromium, firefox } from 'playwright-core'
import type { InboxItem } from '../apps/web/app/lib/types'

const entry = fileURLToPath(
  new URL('../apps/web/app/lib/__tests__/browser/account_inbox.tsx', import.meta.url)
)
const bundle = await Bun.build({
  entrypoints: [entry],
  target: 'browser',
  define: { 'process.env.NODE_ENV': '"production"', 'process.env': '{}' },
})
if (!bundle.success) throw new AggregateError(bundle.logs, 'Cannot build inbox fixture')
const js = await bundle.outputs[0].text()
const base = fileURLToPath(new URL('../apps/web', import.meta.url))
const from = base + '/app/globals.css'
const { css } = await postcss([tailwind({ base })]).process(await Bun.file(from).text(), { from })
for (const engine of [chromium, firefox]) {
  const browser = await engine.launch()
  try {
    for (const hasTouch of [false, true])
      for (const scheme of ['light', 'dark'] as const) {
        const page = await browser.newPage({
          colorScheme: scheme,
          hasTouch,
          viewport: hasTouch ? { width: 390, height: 844 } : { width: 1280, height: 800 },
          deviceScaleFactor: engine === firefox ? (scheme === 'dark' ? 1.5 : 1.25) : 1,
        })
        page.setDefaultTimeout(5000)
        const errors: Error[] = []
        page.on('pageerror', error => {
          console.error(error)
          errors.push(error)
        })
        const calls: [string, string, unknown][] = []
        const pending = Promise.withResolvers<void>()
        const until = { friends: 3, groups: 0, pings: 0 }
        await page.route('**/*', async route => {
          const req = route.request()
          const url = new URL(req.url())
          if (!['https://shown.test', 'https://owner.test'].includes(url.origin))
            return route.abort()
          if (url.pathname === '/')
            return route.fulfill({
              contentType: 'text/html',
              body: `<!doctype html><html data-theme="${scheme}"><meta name="viewport" content="width=device-width"><style>${css}main{height:100dvh;display:flex;flex-direction:column;max-width:30rem}</style><body><script type="module" src="/bundle.js"></script></body></html>`,
            })
          if (url.pathname === '/bundle.js')
            return route.fulfill({ contentType: 'application/javascript', body: js })
          const path = apiTail(url.pathname)
          if (!path?.startsWith('/inbox')) return route.abort()
          calls.push([url.host, path, req.postDataJSON()])
          if (path === '/inbox/read_all') await pending.promise
          const items = [1, 2].map((id): InboxItem => ({
            id,
            source: 'friend',
            kind: 'friend_request',
            unread: true,
            created_at: id,
            actor: {
              username: url.hostname.split('.')[0],
              display_name: url.hostname.split('.')[0],
              avatar_kind: 'identicon',
              avatar_color: null,
            },
            emoji: null,
            role: null,
            scope: null,
            server: null,
            server_name: null,
            channel_name: null,
            message_id: null,
            thread_root_id: null,
            content: null,
            media_filename: null,
          }))
          await route.fulfill({
            json: req.method() === 'GET' ? { items, next: null, until } : { ok: true },
          })
        })
        await page.goto('https://shown.test/')
        const row = page.locator('[data-inbox-item="instance:friend:2"]')
        await row.filter({ hasText: 'owner' }).waitFor()
        const button = (name: string) => page.getByRole('button', { name, exact: true })
        const noOverflow = async () =>
          assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth))
        const screenshot = async (name: string) => {
          const dir = process.env.INBOX_SHOTS
          if (dir)
            await page.screenshot({
              path: `${dir}/${engine.name()}-${hasTouch ? 'phone' : 'desktop'}-${scheme}-${name}.png`,
            })
        }
        await noOverflow()
        await screenshot('list')
        const search = page.getByLabel('Search loaded notifications')
        await search.fill('absent')
        await row.waitFor({ state: 'detached' })
        await button('Clear filters').first().click()
        await row.waitFor()
        const actionInView = async (name: string) => {
          const action = button(name)
          await action.waitFor()
          assert.ok(
            await action.evaluate(el => {
              const box = el.getBoundingClientRect()
              const target = document.elementFromPoint(
                box.x + box.width / 2,
                box.y + box.height / 2
              )
              return box.bottom <= innerHeight && box.top >= 0 && el.contains(target)
            }),
            name + ' must be visible without scrolling'
          )
        }
        await button('Choose folder').click()
        const folders = page.getByRole('dialog', { name: 'Folders', exact: true })
        const folderBody = folders.locator(':scope > div')
        await folders.getByRole('button', { name: /All folders/ }).waitFor()
        assert.equal(await folderBody.evaluate(el => getComputedStyle(el).flexBasis), 'auto')
        assert.ok(
          await folderBody.evaluate(el => el.scrollHeight <= el.clientHeight + 1),
          'The default folders should all fit without scrolling'
        )
        await folders.getByRole('button', { name: 'Close' }).click()
        await button('Filter and sort').click()
        await actionInView('Apply')
        await button('Apply').click()
        await button('Inbox rules').click()
        await button('New rule').click()
        await page.getByLabel('Rule name').waitFor()
        await noOverflow()
        await actionInView('Save rule')
        await screenshot('rule')
        await page.keyboard.press('Escape')
        await page.keyboard.press('Escape')
        await row.locator('..').getByRole('button', { name: 'Notification actions' }).click()
        await page.getByRole('menuitem', { name: 'Mark as read', exact: true }).click()
        await row.waitFor({ state: 'detached' })
        const markAll = page.waitForRequest(req => req.url().endsWith('/inbox/read_all'))
        await page.getByRole('button', { name: 'Mark all as read' }).click()
        await markAll
        await page.getByRole('button', { name: 'Switch account' }).click()
        await row.filter({ hasText: 'shown' }).waitFor()
        const settled = page.waitForLoadState('networkidle')
        pending.resolve()
        await settled
        assert.deepEqual(errors, [])
        assert.deepEqual(calls, [
          ['owner.test', '/inbox', null],
          ['owner.test', '/inbox/read', { source: 'friend', id: 2 }],
          ['owner.test', '/inbox/read_all', { until }],
          ['shown.test', '/inbox', null],
        ])
        console.log(
          engine.name(),
          hasTouch ? 'phone' : 'desktop',
          scheme,
          'account reads and filters passed'
        )
        await page.close()
      }
  } finally {
    await browser.close()
  }
}
