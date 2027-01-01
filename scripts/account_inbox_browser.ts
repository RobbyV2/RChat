// Run with bun scripts/account_inbox_browser.ts for Chromium and Firefox, or set BROWSER to one engine.
import assert from 'node:assert/strict'
import { fileURLToPath } from 'node:url'
import postcss from 'postcss'
import tailwind from '@tailwindcss/postcss'
import { apiTail } from '../apps/web/app/lib/api_version'
import { chromium, firefox, webkit, type Locator } from 'playwright-core'
import type { InboxItem } from '../apps/web/app/lib/types'
import { browserFixture } from './browser_fixture'
import { measure } from './layout_audit_measure'
import { auditIssues, describeAudit } from '../apps/web/app/lib/layout_audit'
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

// The first active choices used to touch. Check the real hit boxes, including
// the transparent part of each touch target, and both rows at enlarged sizes.
async function checkChoices(tabs: Locator) {
  const boxes = await tabs.evaluate(strip => {
    const kinds = strip.closest('header')!.querySelector('[aria-label="Notification kinds"]')!
    const tab = strip.querySelector('[aria-selected="true"]')!.getBoundingClientRect()
    const kind = kinds.querySelector('[aria-pressed="true"]')!.getBoundingClientRect()
    const controls = [strip, kinds].flatMap(row => [...row.querySelectorAll('button')])
    return {
      rem: parseFloat(getComputedStyle(document.documentElement).fontSize),
      gap: kind.top - tab.bottom,
      indent: kind.left - tab.left,
      overflow: Math.max(
        ...[strip, kinds, ...controls].map(el => el.scrollHeight - el.clientHeight)
      ),
      shortest: Math.min(...controls.map(el => el.getBoundingClientRect().height)),
      tallest: Math.max(...controls.map(el => el.getBoundingClientRect().height)),
      touch: matchMedia('(pointer: coarse)').matches,
    }
  })
  const context = JSON.stringify(boxes)
  assert(boxes.gap > 1 && boxes.gap <= boxes.rem / 2 + 1, context)
  assert(Math.abs(boxes.indent) <= 1 && boxes.overflow <= 1, context)
  if (boxes.touch) assert(boxes.shortest >= 44, context)
  assert(boxes.tallest <= Math.max(44, 2 * boxes.rem + 8) + 1, context)
}

async function checkFocus(choice: Locator) {
  const focus = await choice.evaluate(el => {
    const style = getComputedStyle(el)
    const row = el.parentElement!.getBoundingClientRect()
    const item = el.getBoundingClientRect()
    return {
      label: el.textContent,
      active: document.activeElement?.getAttribute('aria-label') ?? document.activeElement?.tagName,
      visible: el.matches(':focus-visible'),
      width: parseFloat(style.outlineWidth),
      offset: parseFloat(style.outlineOffset),
      clipped: Math.max(row.left - item.left, item.right - row.right),
    }
  })
  assert(focus.visible && focus.width > 0 && focus.width + focus.offset <= 0, JSON.stringify(focus))
  assert(focus.clipped <= 1, JSON.stringify(focus))
}

const engines = process.env.BROWSER
  ? [chromium, firefox, webkit].filter(engine => engine.name() === process.env.BROWSER)
  : [chromium, firefox]
assert(engines.length, 'BROWSER must be chromium, firefox or webkit')
for (const engine of engines) {
  const browser = await engine.launch({
    executablePath: process.env[engine.name().toUpperCase() + '_PATH'],
  })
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
        page.setDefaultNavigationTimeout(30000)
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
        const inboxTabs = page.getByRole('tablist', { name: 'Inbox' })
        const checkTabs = async () => {
          const tab = (name: string) => inboxTabs.getByRole('tab', { name, exact: true })
          await tab('Unread').press('End')
          await checkFocus(tab('Letters'))
          await page.keyboard.press('ArrowLeft')
          await checkFocus(tab('Reminders'))
          await page.keyboard.press('ArrowLeft')
          await checkFocus(tab('All'))
          await page.keyboard.press('Home')
          await checkFocus(tab('Unread'))
        }
        const checkFilters = async () => {
          await checkChoices(inboxTabs)
          await button('All kinds').focus()
          const sequence = ['Mentions', 'Replies', 'Reactions', 'Friends']
          for (const kind of sequence) {
            await page.keyboard.press('Tab')
            await checkFocus(button(kind))
          }
          await page.keyboard.press('Space')
          assert.equal(await button('Friends').getAttribute('aria-pressed'), 'true')
          await screenshot('friends-' + page.viewportSize()!.width)
          for (let i = 0; i < sequence.length; i++) await page.keyboard.press('Shift+Tab')
          await checkFocus(button('All kinds'))
          await page.keyboard.press('Space')
        }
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
        await checkFilters()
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
          await checkFilters()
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

        // Filing a notification is local, even for an undismissed friend request.
        // Exercise the account that owns this panel while a different one is shown.
        await page.goto('https://shown.test/?bulk')
        await row.waitFor()
        const other = page.locator('[data-inbox-item="instance:friend:1"]')
        const checks = page.getByRole('checkbox', { name: 'Select notification' })
        const picked = () => page.locator('[data-mail-selected]').count()
        const folder = async (label: RegExp) => {
          await button('Choose folder').click()
          await folders.getByRole('button', { name: label }).click()
        }
        const hit = (item: Locator) => item.getByRole('button').first()
        assert.equal(await checks.count(), 2)
        const { audit } = await measure(page)
        const rows = audit.filter(n => n.label.includes('[data-mail-item]'))
        assert.equal(rows.filter(n => n.mark).length, 2)
        assert.deepEqual(auditIssues(rows).map(describeAudit), [])
        await search.press('Control+a')
        assert.equal(await picked(), 0)
        if (hasTouch) await checks.first().tap()
        else await checks.first().click()
        await hit(other).click({ modifiers: ['Shift'] })
        assert.equal(await picked(), 2)
        assert.equal(await checks.first().getAttribute('aria-checked'), 'true')
        assert.equal(await button('Notification actions').count(), 0)
        await screenshot('selected')
        await noOverflow()
        await hit(row).press('Control+Shift+a')
        assert.equal(await picked(), 0)
        await hit(row).press('Shift+ArrowDown')
        assert.equal(await picked(), 2)
        await hit(other).press('Escape')
        await hit(row).press('Space')
        await hit(other).click({ modifiers: ['Control'] })
        assert.equal(await picked(), 2)
        await button('Archive selected').click()
        await row.waitFor({ state: 'detached' })
        await folder(/^Archive/)
        await row.waitFor()
        await hit(row).press('Meta+a')
        await hit(row).press('Shift+F10')
        await page.getByRole('menuitem', { name: 'Move to trash', exact: true }).click()
        await row.waitFor({ state: 'detached' })
        await folder(/^Trash/)
        await row.waitFor()
        await hit(row).press('Control+a')
        await button('Return selected to inbox').click()
        await row.waitFor({ state: 'detached' })
        await folder(/^Inbox/)
        await row.waitFor()
        await hit(other).click({ button: 'right' })
        await page.getByRole('menuitem', { name: 'Move to folder', exact: true }).click()
        await page.getByLabel('New folder').fill('Projects')
        await button('Create and move').click()
        await other.waitFor({ state: 'detached' })
        if (!hasTouch) {
          const at = await row.boundingBox()
          assert.ok(at)
          await page.mouse.move(at.x + 20, at.y + 20)
          await page.mouse.down()
          try {
            await page.mouse.move(at.x + 40, at.y + 25, { steps: 5 })
            const dest = page.locator('[data-mail-tray-drop="folder:Projects"]')
            await dest.waitFor()
            const box = await dest.boundingBox()
            assert.ok(box)
            await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2, { steps: 5 })
            await page.locator('[data-mail-tray-drop][data-mail-over]').waitFor()
          } finally {
            await page.mouse.up()
          }
        } else if (engine === chromium) {
          // Use the real touch recognizer. A stationary hold can open the
          // menu, but a hold followed by movement must file the row once.
          const at = await row.boundingBox()
          assert.ok(at)
          const cdp = await page.context().newCDPSession(page)
          const send = (type: 'touchStart' | 'touchMove' | 'touchEnd', x = 0, y = 0) =>
            cdp.send('Input.dispatchTouchEvent', {
              type,
              touchPoints: type === 'touchEnd' ? [] : [{ x, y }],
            })
          const y = at.y + at.height / 2
          await send('touchStart', at.x + 25, y)
          try {
            await page.locator('[data-mail-open][data-lifted]').waitFor()
            await send('touchMove', at.x + 55, y)
            const dest = page.locator('[data-mail-tray-drop="folder:Projects"]')
            await dest.waitFor()
            const box = await dest.boundingBox()
            assert.ok(box)
            await send('touchMove', box.x + box.width / 2, box.y + box.height / 2)
            await page.locator('[data-mail-tray-drop][data-mail-over]').waitFor()
          } finally {
            await send('touchEnd')
            await cdp.detach()
          }
        } else {
          await hit(row).press('v')
          await button('Projects').click()
        }
        await row.waitFor({ state: 'detached' })
        await folder(/^Projects/)
        await row.waitFor()
        await other.waitFor()
        await hit(row).press('Delete')
        await row.waitFor({ state: 'detached' })
        await other.waitFor()
        await folder(/^Trash/)
        await row.waitFor()
        await hit(row).press('e')
        await row.waitFor({ state: 'detached' })
        await folder(/^Inbox/)
        await row.waitFor()
        assert.equal(await other.count(), 0)
        assert.deepEqual(calls.slice(4), [['owner.test', '/inbox', null]])
        assert.deepEqual(errors, [])
        console.log(engine.name(), 'notification selection, filing, shortcuts and restore passed')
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
          await checkTabs()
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
          await checkTabs()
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
