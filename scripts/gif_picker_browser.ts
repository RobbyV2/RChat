import assert from 'node:assert/strict'
import { fileURLToPath } from 'node:url'
import postcss from 'postcss'
import tailwind from '@tailwindcss/postcss'
import { chromium, type Locator } from 'playwright-core'
import { apiTail } from '../apps/web/app/lib/api_version'
import { describeIssue, layoutIssues } from '../apps/web/app/lib/layout_check'
import { browserFixture } from './browser_fixture'
import { checkSheetEntry, pullSheetDown } from './browser_sheet'
import { measure, settlePanels } from './layout_audit_measure'

const js = await browserFixture('gif_picker')
const base = fileURLToPath(new URL('../apps/web', import.meta.url))
const from = base + '/app/globals.css'
const { css } = await postcss([tailwind({ base })]).process(await Bun.file(from).text(), { from })
const gif = Buffer.from([
  ...new TextEncoder().encode('GIF89a'),
  1,
  0,
  1,
  0,
  0x80,
  0,
  0,
  0,
  0,
  0,
  255,
  255,
  255,
  0x2c,
  0,
  0,
  0,
  0,
  1,
  0,
  1,
  0,
  0,
  2,
  2,
  0x44,
  1,
  0,
  0x3b,
])
const browser = await chromium.launch()
try {
  for (const hasTouch of [false, true]) {
    const scheme = hasTouch ? 'dark' : 'light'
    const page = await browser.newPage({
      colorScheme: scheme,
      hasTouch,
      viewport: hasTouch ? { width: 390, height: 844 } : { width: 1280, height: 800 },
    })
    page.setDefaultTimeout(7000)
    const requests: string[] = []
    const previews: string[] = []
    const errors: Error[] = []
    page.on('pageerror', error => {
      console.error(error)
      errors.push(error)
    })
    await page.route('**/*', route => {
      const url = new URL(route.request().url())
      if (url.origin !== 'https://picker.test') {
        requests.push(url.origin)
        return route.abort()
      }
      if (url.pathname === '/')
        return route.fulfill({
          contentType: 'text/html',
          body: `<!doctype html><html data-theme="${scheme}"><meta name="viewport" content="width=device-width"><style>${css}</style><body><script type="module" src="/fixture.js"></script></body></html>`,
        })
      if (url.pathname === '/fixture.js')
        return route.fulfill({ contentType: 'application/javascript', body: js })
      if (apiTail(url.pathname) === '/gifs/file') {
        previews.push(url.searchParams.get('u') ?? '')
        return route.fulfill({ contentType: 'image/gif', body: gif })
      }
      if (/^\/wasm\/rchat_wasm(?:_bg\.wasm|(?:_js)?\.js)$/.test(url.pathname))
        return route.fulfill({
          path: fileURLToPath(new URL('../apps/web/public' + url.pathname, import.meta.url)),
          contentType: url.pathname.endsWith('.wasm')
            ? 'application/wasm'
            : 'application/javascript',
        })
      requests.push(url.href)
      return route.abort()
    })
    await page.goto('https://picker.test/')
    const click = (name: string) => page.getByRole('button', { name, exact: true }).click()
    const queries = () => page.locator('body').getAttribute('data-queries')
    const field = page.locator('[data-composer=hosted]')
    const calendar = page.locator('[data-send-later]')
    const picker = page.locator('[data-expression-picker]')
    const add = page.locator('[data-more-actions]')
    const checkTools = async () => {
      const grid = await field.evaluate(el => {
        const row = el.closest('[data-composer-input-row]')!
        const input = el.getBoundingClientRect()
        return [...row.querySelectorAll('.app-icon-control, [data-dm-lock="always"]')]
          .filter(b => b.getClientRects().length)
          .map(button => {
            const b = button.getBoundingClientRect()
            const mark = button.querySelector('svg')?.getBoundingClientRect()
            return {
              label: button.getAttribute('aria-label'),
              side: b.left < input.left ? 'start' : 'end',
              left: b.left,
              right: b.right,
              size: b.width,
              height: b.height,
              offset: (b.top + b.bottom - input.top - input.bottom) / 2,
              mark: mark?.width,
              center: mark ? (mark.left + mark.right - b.left - b.right) / 2 : 0,
            }
          })
      })
      const detail = JSON.stringify(grid)
      assert(grid.length >= 2, detail)
      for (const [i, button] of grid.entries()) {
        assert.equal(button.size, hasTouch ? 44 : 32, detail)
        assert.equal(button.height, button.size, detail)
        if (button.mark) assert.equal(button.mark, hasTouch ? 22 : 20, detail)
        assert(Math.abs(button.offset) <= 0.5 && Math.abs(button.center) <= 0.5, detail)
        if (i && button.side === grid[i - 1].side)
          assert(Math.abs(button.left - grid[i - 1].right) <= 0.5, detail)
      }
    }
    const choices = page.getByRole('dialog', { name: 'Add to message' })
    const tool = async (name: string) => {
      if (!hasTouch) return click(name)
      await add.tap()
      await choices.getByRole('button', { name, exact: true }).tap()
      await choices.waitFor({ state: 'hidden' })
    }
    const send = page.locator('[data-send-button]')
    const menu = page.getByRole('menu')
    const emoji = page.getByLabel('Search emoji', { exact: true })
    const search = page.getByRole('searchbox', { name: 'Search my GIFs' })
    const file = page.locator('[data-pending-file]')
    const time = page.locator('[data-send-later-time]')
    const exit = async (el: Locator) => {
      await page.keyboard.press('Escape')
      await el.waitFor({ state: 'hidden' })
    }
    const secondary = async (button: Locator, opened: Locator) => {
      if (!hasTouch) {
        await button.click({ button: 'right' })
        return opened.waitFor()
      }
      await button.scrollIntoViewIfNeeded()
      const box = await button.boundingBox()
      assert.ok(box)
      const touch = await page.context().newCDPSession(page)
      await touch.send('Input.dispatchTouchEvent', {
        type: 'touchStart',
        touchPoints: [{ x: box.x + box.width / 2, y: box.y + box.height / 2 }],
      })
      try {
        await opened.waitFor()
      } finally {
        await touch.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] })
        await touch.detach()
      }
    }
    await field.waitFor()
    assert.equal(
      await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth),
      true
    )
    assert.equal(await picker.count(), 1)
    assert.equal(await picker.getAttribute('data-expression-picker'), 'gifs')
    await checkTools()
    const hint = page.locator('[data-composer-hint]')
    await hint.waitFor()
    assert.equal(await hint.textContent(), await field.getAttribute('aria-label'))
    assert.equal(await hint.getAttribute('aria-hidden'), 'true')
    if (hasTouch) {
      await add.waitFor()
      const line = () =>
        field.evaluate(el => {
          const row = el.closest<HTMLElement>('[data-composer-input-row]')!
          const buttons = [...row.querySelectorAll('button')].filter(b => b.offsetWidth)
          const box = el.getBoundingClientRect()
          return {
            width: box.width,
            height: row.clientHeight,
            overflow: row.scrollWidth - row.clientWidth,
            buttons: buttons.map(b => b.getAttribute('aria-label')),
            offset: Math.max(
              ...buttons.map(b => {
                const target = b.getBoundingClientRect()
                return Math.abs((target.top + target.bottom - box.top - box.bottom) / 2)
              })
            ),
          }
        })
      const before = await line()
      assert(
        before.width >= 150 && before.height <= 44 && before.overflow <= 1 && before.offset <= 1,
        JSON.stringify(before)
      )
      assert(before.buttons.includes('Record voice message'))
      assert(!before.buttons.includes('Send later') && !before.buttons.includes('Create poll'))
      await field.fill('A short message')
      await hint.waitFor({ state: 'hidden' })
      assert.deepEqual(await line(), before)
      await field.fill('Two lines\nfor the same draft')
      await page.locator('[data-composer-input-row][data-multiline]').waitFor()
      assert((await line()).height > before.height)
      await field.fill('')
      await page.locator('[data-composer-input-row][data-multiline]').waitFor({ state: 'detached' })
      assert.deepEqual(await line(), before)
      // All menu actions must launch outside the closing Add sheet. Widening a
      // phone to a tablet restores the direct buttons without replacing the input.
      const sameField = await field.elementHandle()
      for (const name of ['Create poll', 'Create embed', 'Snippets']) {
        await tool(name)
        const panel = page.getByRole('dialog', { name, exact: true })
        await panel.waitFor()
        await exit(panel)
      }
      await field.fill('Hi')
      await page.setViewportSize({ width: 320, height: 568 })
      await page.evaluate(() => document.documentElement.style.setProperty('--app-zoom', '2'))
      await settlePanels(page)
      const zoom = await line()
      assert(zoom.width >= 96 && zoom.overflow <= 1 && zoom.offset <= 1, JSON.stringify(zoom))
      await field.fill('')
      await hint.waitFor()
      const narrow = await hint.evaluate(el => {
        const rect = el.getBoundingClientRect()
        const send = document.querySelector('[data-send-button]')!.getBoundingClientRect()
        return {
          clipped: el.scrollWidth > el.clientWidth,
          overflow: getComputedStyle(el).textOverflow,
          clear: rect.right <= send.left && rect.left >= 0,
        }
      })
      assert(
        narrow.clipped && narrow.overflow === 'ellipsis' && narrow.clear,
        JSON.stringify(narrow)
      )
      await field.fill('Hi')
      await add.tap()
      await choices.getByRole('button', { name: 'Record voice message' }).waitFor()
      await exit(choices)
      await page.evaluate(() => document.documentElement.style.removeProperty('--app-zoom'))
      await page.setViewportSize({ width: 1024, height: 768 })
      await calendar.waitFor()
      await picker.waitFor()
      await checkTools()
      assert.equal(await field.inputValue(), 'Hi')
      assert(await sameField.evaluate(el => el.isConnected))
      await page.setViewportSize({ width: 390, height: 844 })
      await add.waitFor()
      await field.fill('')
      await settlePanels(page)
      assert.deepEqual(await line(), before)
      console.log('Phone composer', before, '320px at double zoom', zoom)
      await checkSheetEntry(choices, () => add.tap())
      await checkSheetEntry(menu, () => choices.getByRole('button', { name: 'Send later' }).tap())
    } else await calendar.click()
    await menu.getByText('Type a message first').first().waitFor()
    assert.equal(await calendar.getAttribute('aria-expanded'), 'true')
    assert.equal(await menu.getByRole('menuitem', { disabled: true }).count(), 4)
    await exit(menu)
    await tool('GIFs')
    const afterSave = hasTouch ? page.getByRole('button', { name: 'Import GIFs' }) : search
    await search.waitFor()
    if (hasTouch) assert.equal(await search.evaluate(el => el === document.activeElement), false)
    assert.equal(await page.getByRole('button', { name: 'Online' }).count(), 0)
    await page.locator('input[type=file][accept*="image/gif"]').setInputFiles([
      { name: 'Private-dance.gif', mimeType: 'image/gif', buffer: gif },
      { name: 'duplicate.gif', mimeType: 'image/gif', buffer: gif },
      { name: 'bad.gif', mimeType: 'image/gif', buffer: Buffer.from('no') },
    ])
    await page.getByText('Imported 1 GIF. 1 already in My GIFs. Skipped 1.').waitFor()
    assert.equal(await file.count(), 0)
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
    await file.getByText('animation.gif', { exact: true }).waitFor()
    assert.equal(await field.inputValue(), '')
    assert.equal(await picker.getAttribute('data-expression-picker'), 'emoji')
    assert.equal(await queries(), null)
    if (hasTouch) await tool('GIFs')
    else await secondary(picker, search)
    await page.getByText('Remove a file from the draft to attach a GIF.').waitFor()
    assert.equal(await page.getByRole('button', { name: 'Attach Hello' }).isDisabled(), true)
    await exit(search)
    await field.fill('See you soon')
    await field.evaluate((el: HTMLTextAreaElement) => el.setSelectionRange(4, 7))
    await page.locator('[data-format-toolbar]').waitFor()
    await tool('Emoji')
    await emoji.waitFor()
    if (hasTouch) {
      await page.setViewportSize({ width: 320, height: 568 })
      await page.evaluate(() => document.documentElement.style.setProperty('--app-zoom', '2'))
      const cell = page.locator('[data-cell]').first()
      await cell.waitFor()
      await settlePanels(page)
      const metrics = await cell.evaluate(el => {
        const button = el.getBoundingClientRect()
        const glyph = el.querySelector('span')!.getBoundingClientRect()
        const grid = el.closest('[role="listbox"]')!
        return {
          cell: button.width,
          glyph: glyph.width,
          overflow: grid.scrollWidth - grid.clientWidth,
        }
      })
      assert(metrics.cell >= 44 && metrics.glyph <= metrics.cell + 1, JSON.stringify(metrics))
      assert(metrics.overflow <= 1, JSON.stringify(metrics))
      const { layout, frame } = await measure(page)
      assert.deepEqual(layoutIssues(layout, frame).map(describeIssue), [], 'Emoji and formatting')
    }
    await emoji.fill('grinning face')
    await page.locator('[data-cell]').filter({ hasText: '😀' }).first().click()
    assert.equal(await field.inputValue(), 'See 😀 soon')
    if (hasTouch) {
      await page.evaluate(() => document.documentElement.style.removeProperty('--app-zoom'))
      await page.setViewportSize({ width: 390, height: 844 })
    }
    if (hasTouch) {
      await checkSheetEntry(menu, () => secondary(send, menu))
      await pullSheetDown(menu.getByText('Send later', { exact: true }))
      await menu.waitFor({ state: 'detached' })
    } else {
      await secondary(send, menu)
      await exit(menu)
    }
    assert.equal(await page.locator('body').getAttribute('data-sent'), null)
    assert.equal(await page.locator('body').getAttribute('data-uploaded'), null)
    await field.press('Control+Shift+Enter')
    await menu.getByText('Pick a date and time').click()
    await time.waitFor()
    await page.evaluate(() => window.composerFixture.replace('New text'))
    await click('Schedule')
    await page.getByText('The draft or conversation changed. Open Send later again.').waitFor()
    await click('Cancel')
    assert.equal(await page.locator('body').getAttribute('data-scheduled'), null)
    await (hasTouch ? send : calendar).press('ArrowDown')
    await menu.getByText('In 1 hour', { exact: true }).click()
    await page.locator('[data-scheduled-chip]').waitFor()
    const result = await page.evaluate(() => ({ ...document.body.dataset }))
    assert.equal(result.sent, undefined)
    assert.deepEqual(JSON.parse(result.uploaded!), ['animation.gif', 'image/gif', gif.length])
    const scheduled = JSON.parse(result.scheduled!)
    assert.equal(scheduled.dm_id, 2)
    assert.equal(scheduled.content, 'New text')
    assert.equal(scheduled.media_id, 'media')
    assert.equal(result.scheduled!.includes('Hello'), false)
    assert.equal(await file.count(), 0)
    assert.equal(await field.inputValue(), '')
    await field.fill('Second message')
    await field.press('Control+Shift+Enter')
    await menu.getByText('In 1 hour', { exact: true }).click()
    await page.locator('[data-scheduled-chip]').click()
    const rows = page.locator('[data-scheduled-row]')
    const edit = (index: number) => rows.nth(index).getByLabel('Edit', { exact: true }).click()
    const editor = page.getByLabel('Edit message', { exact: true })
    await edit(0)
    for (const next of ['switch', 'type', 'reopen', 'stale error']) {
      await editor.fill('Submitted')
      await editor.press('Enter')
      if (next === 'switch') await edit(1)
      if (next === 'reopen') {
        await editor.press('Escape')
        await edit(1)
      }
      await editor.fill('Still editing')
      await page.evaluate(
        error => window.composerFixture.finishEdit(error),
        next === 'stale error' ? 'Outdated response' : null
      )
      await settlePanels(page)
      assert.equal(await editor.count(), 1, next)
      assert.equal(await editor.inputValue(), 'Still editing')
      assert.equal(await page.getByText('Outdated response').count(), 0)
    }
    await editor.press('Enter')
    await page.evaluate(() => window.composerFixture.finishEdit('Please retry'))
    await page.getByText('Please retry', { exact: true }).waitFor()
    await editor.press('Enter')
    await page.evaluate(() => window.composerFixture.finishEdit(null))
    await editor.waitFor({ state: 'detached' })
    await exit(rows.first())
    await page.evaluate(() => window.composerFixture.scheduling(false))
    await calendar.waitFor({ state: 'detached' })
    await page.locator('[data-scheduled-chip]').waitFor()
    await page.evaluate(() => window.composerFixture.scheduling(true))
    await calendar.waitFor({ state: 'attached' })
    await page.evaluate(() => window.composerFixture.encrypt())
    await calendar.waitFor({ state: 'detached' })
    await page.evaluate(() => window.composerFixture.noFiles())
    await page.locator('[data-expression-picker=emoji]').waitFor({ state: 'attached' })
    await click('Manage My GIFs')
    await page.getByRole('button', { name: 'Manage Hello' }).waitFor()
    assert.equal(await page.getByRole('button', { name: 'Attach Hello' }).count(), 0)
    await click('Manage Hello')
    await page.getByLabel('Search name').waitFor()
    await click('Back')
    await exit(search)
    assert.equal(await queries(), null)
    await page.goto('https://picker.test/?online')
    await tool('GIFs')
    await page.getByRole('radio', { name: 'Recent' }).click()
    await page.getByRole('button', { name: 'Attach Hello' }).waitFor()
    await search.fill('private phrase')
    await click('Online')
    assert.equal(await page.getByRole('searchbox').inputValue(), '')
    await page.getByText('No GIFs match that.').waitFor()
    assert.equal(await queries(), '[""]')
    await page.getByRole('searchbox').fill('cats')
    await page.waitForFunction(() => document.body.dataset.queries === '["","cats"]')
    const online = page.getByRole('button', { name: 'A cat' })
    await online.locator('img').first().waitFor({ state: 'attached' })
    await online.scrollIntoViewIfNeeded()
    await page.waitForFunction(
      () => document.querySelector<HTMLImageElement>('[data-gif] img')?.naturalWidth
    )
    assert.deepEqual(previews, ['https://media.example.org/preview.gif'])
    await online.click()
    assert.equal(
      await page.locator('body').getAttribute('data-sent'),
      'https://media.example.org/cat.gif'
    )
    assert.equal(await file.count(), 0)
    await field.fill('Look')
    if (hasTouch) await tool('GIFs')
    else await secondary(picker, search)
    await click('Online')
    await page.getByRole('searchbox').fill('cats')
    await online.click()
    assert.equal((await field.inputValue()).trim(), 'Look https://media.example.org/cat.gif')
    if (hasTouch) await tool('GIFs')
    else await secondary(picker, search)
    await click('Online')
    await click('My GIFs')
    await page.evaluate(() => window.composerFixture.replace('A replacement draft'))
    await search.waitFor({ state: 'hidden' })
    assert.equal(await field.inputValue(), 'A replacement draft')
    await field.fill('')
    await tool('GIFs')
    await click('Clear My GIFs')
    await page.keyboard.press('Escape')
    await page.getByRole('button', { name: 'Attach Hello' }).waitFor()
    await click('Clear My GIFs')
    await page.getByText('Clear My GIFs?', { exact: true }).waitFor()
    await click('Clear My GIFs')
    await page.getByText('Keep your GIFs on this device').waitFor()
    assert.equal(await afterSave.evaluate(el => el === document.activeElement), true)
    await page.goto('https://picker.test/?online&admin&missing')
    await tool('GIFs')
    await click('Online')
    await click('Configure GIF provider')
    assert.equal(await queries(), '[""]')
    assert.deepEqual(await page.evaluate(() => window.composerFixture.adminPage()), {
      section: 'features',
      item: null,
      row: 'gifs',
    })
    assert.deepEqual(requests, [])
    assert.deepEqual(errors, [])
    await page.close()
  }
} finally {
  await browser.close()
}
