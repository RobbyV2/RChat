// Run with bun scripts/account_inbox_browser.ts and Playwright Chromium and Firefox installed.
import assert from 'node:assert/strict'
import { fileURLToPath } from 'node:url'
import postcss from 'postcss'
import tailwind from '@tailwindcss/postcss'
import { apiTail } from '../apps/web/app/lib/api_version'
import { chromium, firefox, type Locator } from 'playwright-core'
import type { InboxItem } from '../apps/web/app/lib/types'
import { browserFixture } from './browser_fixture'
import { measure } from './layout_audit_measure'
import { describeIssue, layoutIssues } from '../apps/web/app/lib/layout_check'

const js = await browserFixture('account_inbox')
const base = fileURLToPath(new URL('../apps/web', import.meta.url))
const from = base + '/app/globals.css'
const { css } = await postcss([tailwind({ base })]).process(await Bun.file(from).text(), { from })

// Measure the content box against the actual tab panel, not just its immediate
// parent. This catches both a bare status line and two nested padded boxes.
async function checkEmpty(message: Locator) {
  await message.waitFor()
  const inset = await message.evaluate(el => {
    const panel = el.closest('[role="tabpanel"]')!
    const state = el.closest('[data-empty-state]')!
    const outer = panel.getBoundingClientRect()
    const box = el.getBoundingClientRect()
    const bounds = state.getBoundingClientRect()
    const top = state.firstElementChild!.getBoundingClientRect().top
    const bottom = state.lastElementChild!.getBoundingClientRect().bottom
    const rem = parseFloat(getComputedStyle(document.documentElement).fontSize)
    return {
      left: box.left - outer.left,
      right: outer.right - box.right,
      top: top - bounds.top,
      bottom: bounds.bottom - bottom,
      overflow: panel.scrollWidth - panel.clientWidth,
      rem,
    }
  })
  for (const gap of [inset.left, inset.right, inset.top, inset.bottom])
    assert(Math.abs(gap - inset.rem) < 1, JSON.stringify(inset))
  assert(inset.overflow <= 1, JSON.stringify(inset))
  return inset
}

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
        let empty = false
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
          if (empty && path === '/me/reminders')
            return route.fulfill({ json: { reminders: [], next: null } })
          if (empty && path === '/letters') return route.fulfill({ json: [] })
          if (empty && path === '/inbox')
            return route.fulfill({ json: { items: [], next: null, until } })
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
        const gutter = await row.evaluate(el => {
          const panel = el.closest('[role="tabpanel"]')!.getBoundingClientRect()
          const list = el.closest('ul')!.getBoundingClientRect()
          return [list.left - panel.left, panel.right - list.right]
        })
        assert(
          gutter.every(gap => Math.abs(gap - 6) < 1),
          JSON.stringify(gutter)
        )
        const search = page.getByLabel('Search loaded notifications')
        await search.fill('absent')
        await row.waitFor({ state: 'detached' })
        await checkEmpty(page.getByText('No matches in the loaded notifications.'))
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
        if (hasTouch) {
          await page.setViewportSize({ width: 320, height: 568 })
          await page.evaluate(() => document.documentElement.style.setProperty('--app-zoom', '2'))
          const { layout, frame } = await measure(page)
          assert.deepEqual(layoutIssues(layout, frame).map(describeIssue), [], 'Populated inbox')
          await screenshot('enlarged-list')
        }
        await row.locator('..').getByRole('button', { name: 'Notification actions' }).click()
        if (hasTouch) {
          const menu = page.getByRole('menu')
          await menu.waitFor()
          assert.ok(
            await menu
              .locator('[data-menu-item]')
              .evaluateAll(
                items =>
                  items.length > 0 && items.every(el => el.scrollHeight <= el.clientHeight + 1)
              ),
            'Each wrapped label must fit its own menu item'
          )
        }
        await page.getByRole('menuitem', { name: 'Mark as read', exact: true }).click()
        await row.waitFor({ state: 'detached' })
        if (hasTouch) {
          await page.evaluate(() => document.documentElement.style.removeProperty('--app-zoom'))
          await page.setViewportSize({ width: 390, height: 844 })
        }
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
        empty = true
        await page.goto('https://shown.test/?empty')
        await page.locator('[data-inbox-button]').click()
        await page.locator('[data-view-actor]').first().waitFor()
        const tabs = [
          ['Unread', "You're all caught up."],
          ['All', 'No notifications yet.'],
          ['Reminders', 'No reminders. Use Remind me on a message.'],
          ['Letters', 'No letters yet. Choose New letter to start a conversation.'],
        ] as const
        for (const enlarged of hasTouch ? [false, true] : [false]) {
          if (enlarged) {
            await page.setViewportSize({ width: 320, height: 700 })
            await page.evaluate(() =>
              document.documentElement.style.setProperty('--app-zoom', '1.4')
            )
          }
          for (const [tab, line] of tabs) {
            await page.getByRole('tab', { name: tab, exact: true }).click()
            const message = page.getByRole('tabpanel').getByText(line, { exact: true })
            const inset = await checkEmpty(message)
            const close = await button('Close inbox').boundingBox()
            assert(
              close && close.x + close.width <= page.viewportSize()!.width + 1,
              JSON.stringify(close)
            )
            if (hasTouch) assert(close.width >= 44 && close.height >= 44)
            assert(!enlarged || inset.rem > 20)
            console.log(
              engine.name(),
              page.viewportSize()!.width,
              scheme,
              tab,
              JSON.stringify(inset)
            )
            await screenshot((enlarged ? 'enlarged-' : 'empty-') + tab)
          }
        }
        if (hasTouch && scheme === 'dark') {
          await page.setViewportSize({ width: 320, height: 568 })
          await page.goto('https://shown.test/?notices')
          await page.evaluate(() => document.documentElement.style.setProperty('--app-zoom', '2'))
          await page.locator('[data-inbox-button]').click()
          const notice = page.getByText('Welcome to the garden', { exact: true })
          await notice.waitFor()
          for (const tab of ['Unread', 'Reminders']) {
            await page.getByRole('tab', { name: tab, exact: true }).click()
            if (tab === 'Unread') {
              await button('Dismiss').click({ trial: true })
              await button('Open').click({ trial: true })
            } else {
              await notice.waitFor({ state: 'detached' })
              await page.getByText('No reminders. Use Remind me on a message.').waitFor()
            }
            const { layout, frame } = await measure(page)
            assert.deepEqual(layoutIssues(layout, frame).map(describeIssue), [], tab)
            await screenshot('notices-' + tab)
          }
        }
        assert.deepEqual(errors, [])
        await page.close()
      }
  } finally {
    await browser.close()
  }
}
