// Run with bun scripts/account_controls_browser.ts. BROWSER=webkit or firefox selects another engine.
import assert from 'node:assert/strict'
import { fileURLToPath } from 'node:url'
import postcss from 'postcss'
import tailwind from '@tailwindcss/postcss'
import { chromium, firefox, webkit, type Page } from 'playwright-core'
import { browserFixture } from './browser_fixture'

async function checkBadges(page: Page, width: number, zoom: number) {
  const selector =
    '[data-unread-server] [data-ping-badge], [data-sample-badges] > *, [data-sample-choices] [aria-pressed="true"] .rounded-full'
  const badges = await page.locator(selector).evaluateAll(elements => {
    const context = document.createElement('canvas').getContext('2d')!
    const centerY = (box: DOMRect) => box.top + box.height / 2
    return elements.map(badge => {
      const row = badge.closest('[data-unread-server]')
      const item = row ? row.querySelector('button')! : badge.parentElement!
      const glyph = item.querySelector('[data-place-glyph]')
      const content = row ? badge.querySelector('[aria-hidden]')! : badge.firstElementChild!
      const text = content.textContent!
      const box = badge.getBoundingClientRect()
      // Word-grid numbers sit on the corner of a button, outside the line.
      const corner = badge.closest('[data-sample-choices]') && !badge.closest('[data-poll-option]')
      const line: Element[] = corner ? [] : [item]
      // When the pane is too narrow the glyph disappears and Mark read gets its own line.
      if (row && glyph?.getClientRects().length)
        line.push(glyph, row.querySelector('button:last-child svg')!)

      // An empty inline block marks the alphabetic baseline. Measure the ink of
      // the label, since a centered line box can still put it too low.
      const style = getComputedStyle(content)
      context.font = `${style.fontWeight} ${style.fontSize} ${style.fontFamily}`
      const ink = context.measureText(text)
      const marker = document.createElement('span')
      marker.style.display = 'inline-block'
      content.append(marker)
      const baseline = marker.getBoundingClientRect().top
      marker.remove()
      const label = content.getBoundingClientRect()
      return {
        text,
        unread: !!row,
        height: box.height,
        offsets: line.map(el => centerY(el.getBoundingClientRect()) - centerY(box)),
        x: label.left + label.width / 2 - (box.left + box.width / 2),
        y:
          baseline +
          (ink.actualBoundingBoxDescent - ink.actualBoundingBoxAscent) / 2 -
          centerY(box),
      }
    })
  })
  const unread = badges.filter(b => b.unread)
  assert.deepEqual(unread.map(b => b.text).sort(), ['1', '12', '7', '99+'])
  // The badge, pill, initial and two numbered circles keep their original sizes.
  const samples = badges.filter(b => !b.unread)
  assert.deepEqual(
    samples.map(b => [b.text, Math.round(b.height / zoom)]),
    [
      ['1', 18],
      ['12+', 18],
      ['GIF', 20],
      ['R', 20],
      ['1', 16],
      ['1', 20],
    ]
  )
  for (const badge of badges) {
    const detail = JSON.stringify({ width, zoom, badge })
    if (badge.unread && zoom === 1) assert.equal(badge.offsets.length, 3, detail)
    assert(
      badge.offsets.every(offset => Math.abs(offset) <= 1),
      detail
    )
    assert(Math.abs(badge.x) <= 1 && Math.abs(badge.y) <= 1, detail)
  }
}

async function avatarAlignment(page: Page, css: string) {
  await page.route('**/avatars/**', route =>
    route.fulfill({
      path: fileURLToPath(new URL('../apps/web/public/rchat_logo.png', import.meta.url)),
      contentType: 'image/png',
    })
  )
  await page.goto('https://shown.test/?avatars')
  await page.addStyleTag({ content: css })
  const ring = page.locator('[data-self-dm-empty] .ring-4')
  await ring.locator('[data-avatar-picture="shown"]').waitFor()
  await page.locator('[data-avatar-samples] [data-avatar-picture="shown"]').waitFor()
  for (const [width, zoom, builtin] of [
    [390, 1],
    [320, 2],
    [1280, 0.75],
    [390, 2, true],
  ] as const) {
    if (builtin) {
      await page.evaluate(() => window.accountControls.hidePictures())
      await page.locator('[data-avatar-picture]').first().waitFor({ state: 'detached' })
    }
    await page.setViewportSize({ width, height: 844 })
    const metrics = await ring.evaluate((ring, zoom) => {
      document.documentElement.style.setProperty('--app-zoom', String(zoom))
      // A line box around an inline picture adds space under the image and turns
      // the personal-space ring into an oval, even when the photo itself is square.
      const slots = [ring, ...document.querySelectorAll('[data-avatar-samples] > span')]
      return slots.map(slot => {
        const box = slot.getBoundingClientRect()
        const face = (
          slot.querySelector('[data-avatar-picture] > img:last-child') ?? slot.firstElementChild!
        ).getBoundingClientRect()
        return [
          box.width,
          box.height,
          face.width,
          face.height,
          box.left - face.left,
          box.top - face.top,
        ]
      })
    }, zoom)
    assert.deepEqual(
      metrics,
      [64, 28, 28, 28].map(n => [n, n, n, n, 0, 0]),
      JSON.stringify({ width, zoom, metrics })
    )
  }
}

async function remoteComposer(page: Page, css: string) {
  await page.goto('https://shown.test/?remote')
  await page.addStyleTag({ content: css })
  const row = page.locator('[data-remote-controls]')
  const field = row.getByRole('textbox', { name: 'Message' })
  await field.fill('Remote draft')
  await row.getByRole('button', { name: 'Create poll' }).waitFor()
  const send = row.getByRole('button', { name: 'Send', exact: true })
  for (const [width, zoom] of [
    [390, 1],
    [320, 2],
    [1280, 1],
  ]) {
    await page.setViewportSize({ width, height: 844 })
    await page.evaluate(
      zoom => document.documentElement.style.setProperty('--app-zoom', String(zoom)),
      zoom
    )
    await send.scrollIntoViewIfNeeded()
    const metrics = await row.evaluate(el => {
      const input = el.querySelector('textarea')!.getBoundingClientRect()
      const buttons = [...el.querySelectorAll('button')].map(b => b.getBoundingClientRect())
      return {
        width: el.clientWidth,
        overflow: el.scrollWidth - el.clientWidth,
        field: input.width,
        gap: buttons[0].top - input.bottom,
        controls: buttons.map(b => [b.width, b.height, b.top - buttons[0].top]),
      }
    })
    const detail = JSON.stringify({ width, zoom, metrics })
    assert.equal(await field.inputValue(), 'Remote draft')
    assert(await send.isEnabled())
    assert(metrics.overflow <= 1 && metrics.controls.length >= 3, detail)
    for (const [w, h, offset] of metrics.controls)
      assert(w === h && w <= 44 && Math.abs(offset) <= 1, detail)
    if (width <= 390) {
      assert(metrics.field >= metrics.width - 1 && metrics.gap >= 0, detail)
    } else assert(metrics.field > metrics.width / 2 && metrics.gap < 0, detail)
  }
  await row.locator('[data-file-input]').setInputFiles({
    name: 'draft.txt',
    mimeType: 'text/plain',
    buffer: Buffer.from('Attached to the channel'),
  })
  const attachment = page.getByText('draft.txt')
  await attachment.waitFor()
  for (const width of [390, 1280]) {
    await page.setViewportSize({ width, height: 844 })
    await page.getByRole('button', { name: 'Pinned messages', exact: true }).click()
    const replies = page.getByRole('button', { name: 'Replies (1)' })
    await replies.waitFor()
    assert(!(await field.isVisible()))
    assert(!(await attachment.isVisible()))
    if (width === 1280) {
      await replies.click()
      const reply = row.getByRole('textbox', { name: 'Reply' })
      assert.equal(await reply.inputValue(), '')
      assert(!(await attachment.isVisible()))
      await reply.fill('A separate reply')
      await page.getByRole('button', { name: 'Back to pinned messages' }).click()
    }
    await page.getByRole('button', { name: 'Back to messages' }).click()
    assert.equal(await field.inputValue(), 'Remote draft')
    assert(await attachment.isVisible())
    assert(await send.isEnabled())
  }
  await page.getByRole('combobox', { name: 'Channel', exact: true }).selectOption('2')
  assert.equal(await field.inputValue(), '')
  assert(!(await attachment.isVisible()))
  assert(await send.isDisabled())
}

async function forwardStability(page: Page, css: string) {
  await page.goto('https://shown.test/?forward')
  await page.addStyleTag({ content: css })
  const pill = page.locator('[data-forward-pill="open"]')
  await pill.waitFor()
  for (const [width, zoom] of [
    [950, 1],
    [390, 1],
    [244, 1],
    [244, 2],
  ]) {
    await page.setViewportSize({ width, height: 650 })
    const observed = await pill.evaluate(async (el, zoom) => {
      document.documentElement.style.fontSize = zoom * 100 + '%'
      const top = el.getBoundingClientRect().top
      const body = document.querySelector('[data-forward] .md-p')!
      let swapped = false
      for (let i = 0; i < 5; i++) {
        window.accountControls.refreshSource()
        await new Promise(requestAnimationFrame)
        if (!el.isConnected || !body.isConnected || el.getBoundingClientRect().top !== top)
          swapped = true
      }
      const links = [...el.querySelectorAll('button')].map(b => b.getBoundingClientRect())
      return {
        swapped,
        count: document.body.dataset.lookups,
        borderHeight: parseFloat(getComputedStyle(el, '::before').height),
        height: el.getBoundingClientRect().height,
        links: links.length,
        separate: links[0].right <= links[1].left && links[1].right <= innerWidth + 1,
        touch: matchMedia('(pointer: coarse)').matches,
        overflow: el.scrollWidth - el.clientWidth,
      }
    }, zoom)
    const detail = JSON.stringify({ width, zoom, observed })
    assert.equal(observed.links, 2, detail)
    assert(!observed.swapped && observed.count === '1', detail)
    assert(observed.overflow <= 1 && observed.separate, detail)
    assert.equal(observed.borderHeight, 28 * zoom, detail)
    if (zoom === 1) assert.equal(observed.height, observed.touch ? 44 : 28, detail)
  }
}

async function homeAccounts(page: Page) {
  const base = fileURLToPath(new URL('../apps/web', import.meta.url))
  const from = base + '/app/globals.css'
  const { css } = await postcss([tailwind({ base })]).process(await Bun.file(from).text(), { from })
  await page.goto('https://shown.test/?accounts')
  await page.addStyleTag({ content: css })
  const home = page.locator('[data-home]')
  const strip = home.getByRole('group', { name: 'Accounts', exact: true })
  const add = strip.getByRole('button', { name: 'Add an instance', exact: true })
  await add.waitFor()
  await strip.getByRole('button', { pressed: true }).filter({ hasText: 'shown.test' }).waitFor()
  await strip.getByRole('button', { pressed: false }).filter({ hasText: 'owner.test' }).waitFor()
  const first = page.locator('[data-sample-choices] [data-poll-option="1"]')
  await first.press('Space')
  await page.locator('[data-sample-choices] [data-poll-option][aria-pressed="true"]').waitFor()
  for (const [width, zoom] of [
    [1280, 1],
    [768, 1.5],
    [390, 1],
    [390, 2],
    [360, 1.5],
    [320, 1],
    [320, 1.25],
    [320, 2],
  ]) {
    await page.setViewportSize({ width, height: 844 })
    await page.evaluate(async zoom => {
      document.documentElement.style.fontSize = zoom * 100 + '%'
      await document.fonts.ready
    }, zoom)
    await add.scrollIntoViewIfNeeded()
    const metrics = await strip.evaluate(el => {
      const bounds = el.getBoundingClientRect()
      const items = [...el.querySelectorAll('button')].map(button => {
        const { left, right, top, height } = button.getBoundingClientRect()
        // A card has separate account and status lines. Neither label should
        // get squeezed into a column of letters.
        const walker = document.createTreeWalker(button, NodeFilter.SHOW_TEXT)
        const range = document.createRange()
        let lines = 0
        for (let n = walker.nextNode(); n; n = walker.nextNode()) {
          if (!n.textContent?.trim()) continue
          range.selectNodeContents(n)
          const rows = new Set([...range.getClientRects()].map(rect => rect.top))
          lines = Math.max(lines, rows.size)
        }
        return {
          left,
          right,
          center: top + height / 2,
          lines,
          overflow: button.scrollWidth - button.clientWidth,
        }
      })
      return {
        items,
        left: bounds.left,
        right: bounds.right,
        scroll: el.scrollWidth - el.clientWidth,
      }
    })
    const detail = JSON.stringify({ width, zoom, metrics })
    assert.equal(metrics.items.length, 3, detail)
    assert(metrics.left >= 0 && metrics.right <= width + 1, detail)
    if (width <= 390) assert(metrics.scroll > 0, detail)
    for (const [i, item] of metrics.items.entries()) {
      assert.equal(item.lines, 1, detail)
      assert(item.overflow <= 1 && Math.abs(item.center - metrics.items[0].center) <= 1, detail)
      if (i) assert(item.left >= metrics.items[i - 1].right, detail)
    }
    const last = metrics.items[2]
    assert(last.left >= metrics.left - 1 && last.right <= metrics.right + 1, detail)
    assert(await home.evaluate(el => el.scrollWidth <= el.clientWidth + 1), detail)
    await checkBadges(page, width, zoom)
  }
  await add.click()
  assert.equal(await page.evaluate(() => window.accountControls.dialog()), 'add_instance')
  await remoteComposer(page, css)
  await avatarAlignment(page, css)
  await forwardStability(page, css)
  const touch = await browser.newPage({ hasTouch: true })
  try {
    await installRoutes(touch)
    await forwardStability(touch, css)
  } finally {
    await touch.close()
  }
}

const js = await browserFixture('account_controls')
function installRoutes(page: Page) {
  return page.route('**/*', async route => {
    const path = new URL(route.request().url()).pathname
    if (path === '/bundle.js')
      return route.fulfill({ contentType: 'application/javascript', body: js })
    if (/^\/wasm\/rchat_wasm(?:_bg\.wasm|(?:_js)?\.js)$/.test(path))
      return route.fulfill({
        path: fileURLToPath(new URL('../apps/web/public' + path, import.meta.url)),
        contentType: path.endsWith('.wasm') ? 'application/wasm' : 'application/javascript',
      })
    if (path !== '/') return route.fulfill({ json: [] })
    return route.fulfill({
      contentType: 'text/html',
      body: '<!doctype html><html lang="en" data-theme="dark"><meta name="viewport" content="width=device-width"><body><script type="module" src="/bundle.js"></script></body></html>',
    })
  })
}
const engine =
  process.env.BROWSER === 'webkit' ? webkit : process.env.BROWSER === 'firefox' ? firefox : chromium
const browser = await engine.launch({
  executablePath: process.env[engine.name().toUpperCase() + '_PATH'],
})
try {
  const context = await browser.newContext()
  const page = await context.newPage()
  page.setDefaultTimeout(5000)
  const errors: Error[] = []
  page.on('pageerror', error => {
    errors.push(error)
    console.error(error)
  })
  await installRoutes(page)
  await page.goto('https://shown.test/')
  const home = page.getByRole('region', { name: 'Home', exact: true })
  const messages = page.getByRole('region', { name: 'Messages', exact: true })
  const palette = page.locator('[data-palette-input]')
  await home.locator('[data-palette-button]').waitFor()
  const thread = page.locator('[data-thread-panel]')
  const draft = thread.locator('textarea')
  await draft.fill('For later')
  for (const width of [1280, 390]) {
    await page.setViewportSize({ width, height: 844 })
    await page.evaluate(() => window.accountControls.channelFeatures({ threads: false }))
    await thread.getByText('Threads are turned off in this channel.', { exact: true }).waitFor()
    assert.equal(await draft.count(), 0)
    assert.equal(await thread.getByText('Thread reply', { exact: true }).isVisible(), true)
    await page.evaluate(() => window.accountControls.channelFeatures({ threads: true }))
    await draft.waitFor()
    assert.equal(await draft.inputValue(), 'For later')
    for (const [replies, forwarding] of [
      [false, true],
      [true, false],
    ]) {
      await page.evaluate(choices => window.accountControls.channelFeatures(choices), {
        replies,
        forwarding,
      })
      await messages
        .locator('[data-mid="12"]')
        .getByText('Root message', { exact: true })
        .click({ button: 'right' })
      const menu = page.getByRole('menu')
      await menu.waitFor()
      assert.equal(
        await menu.getByRole('menuitem', { name: 'Reply', exact: true }).count(),
        Number(replies)
      )
      assert.equal(
        await menu.getByRole('menuitem', { name: 'Forward', exact: true }).count(),
        Number(forwarding)
      )
      const rows = menu.locator('[data-menu-item]')
      assert.equal(await menu.getAttribute('aria-label'), 'Actions')
      await page.keyboard.press('End')
      assert(await rows.last().evaluate(el => el === document.activeElement))
      await page.keyboard.press('ArrowDown')
      assert(await rows.first().evaluate(el => el === document.activeElement))
      const target = replies ? 'Reply' : 'Forward'
      await page.keyboard.type(target.toLowerCase())
      assert(
        await menu
          .getByRole('menuitem', { name: target, exact: true })
          .evaluate(el => el === document.activeElement)
      )
      await page.keyboard.press('Escape')
      await menu.waitFor({ state: 'hidden' })
    }
    for (const [reactions, pins] of [
      [false, true],
      [true, false],
    ]) {
      await page.evaluate(choices => window.accountControls.channelFeatures(choices), {
        reactions,
        pins,
      })
      await messages
        .locator('[data-mid="12"]')
        .getByText('Root message', { exact: true })
        .click({ button: 'right' })
      const menu = page.getByRole('menu')
      await menu.waitFor()
      assert.equal(
        await menu.getByRole('button', { name: 'Add reaction', exact: true }).count(),
        Number(reactions)
      )
      assert.equal(
        await menu.getByRole('menuitem', { name: 'Pin Message', exact: true }).count(),
        Number(pins)
      )
      await page.keyboard.press('Escape')
    }
    await page.evaluate(() => {
      window.accountControls.channelFeatures({ typing: true })
      window.accountControls.noteTyping()
    })
    const typers = messages.locator('[data-typing]')
    await typers.waitFor()
    await page.evaluate(() => window.accountControls.channelFeatures({ typing: false }))
    await typers.waitFor({ state: 'hidden' })
    const row = messages.locator('[data-mid="12"]')
    await page.evaluate(() => window.accountControls.channelFeatures({ edits: true }))
    await row.getByText('Root message', { exact: true }).click({ button: 'right' })
    await page.getByRole('menuitem', { name: 'Edit Message', exact: true }).click()
    const edit = row.getByLabel('Edit message', { exact: true })
    await edit.fill('Edited draft')
    await page.evaluate(() => window.accountControls.channelFeatures({ edits: false }))
    await edit.waitFor({ state: 'hidden' })
    assert.equal(await row.getByText('Message text editing is turned off here.').isVisible(), true)
    await page.evaluate(() => window.accountControls.channelFeatures({ edits: true }))
    await edit.waitFor()
    assert.equal(await edit.inputValue(), 'Edited draft')
    await edit.press('Escape')
    await page.evaluate(() => window.accountControls.channelFeatures({ edits: false }))
    await row.getByText('Root message', { exact: true }).click({ button: 'right' })
    await page.getByRole('menu').waitFor()
    assert.equal(await page.getByRole('menuitem', { name: 'Edit Message', exact: true }).count(), 0)
    await page.keyboard.press('Escape')
    await page.evaluate(() => window.accountControls.rootPicture(true))
    await row.getByText('Root message', { exact: true }).click({ button: 'right' })
    await page.getByRole('menuitem', { name: 'Edit Image Description', exact: true }).click()
    const description = row.getByLabel('Describe this image')
    await description.waitFor()
    assert.equal(await description.inputValue(), 'A cat')
    assert.equal(await description.evaluate(el => document.activeElement === el), true)
    assert.equal(await edit.count(), 0)
    await description.fill('A sleeping cat')
    await description.press('Escape')
    await description.waitFor({ state: 'hidden' })
    await page.evaluate(() => window.accountControls.rootPicture(false))
    const editor = messages.locator('textarea[data-composer]').first()
    const mention = page.getByRole('option', { name: /@everyone/ })
    await page.evaluate(() => window.accountControls.channelFeatures({ mention_everyone: true }))
    await editor.fill('@eve')
    await mention.waitFor()
    await page.evaluate(() => window.accountControls.channelFeatures({ mention_everyone: false }))
    await mention.waitFor({ state: 'hidden' })
    assert.equal(await editor.inputValue(), '@eve')
    await editor.fill('')
    await page.evaluate(() => window.accountControls.channelFeatures({}))
  }
  await draft.fill('')
  await page.setViewportSize({ width: 1280, height: 900 })

  for (const guard of ['confirm', 'preview', 'viewing'] as const) {
    await page.evaluate(guard => window.accountControls.guard(guard), guard)
    await page.keyboard.press('Control+k')
    assert.equal(await page.evaluate(() => window.accountControls.actor()), null, guard)
  }
  await page.evaluate(() => window.accountControls.guard(null))

  await home.locator('[data-palette-button]').click()
  assert.equal(await page.evaluate(() => window.accountControls.actor()), 'owner.test')
  await page.keyboard.press('Control+k')
  const openPoll = async () => {
    const quick = home.getByRole('region', { name: 'Quick actions' })
    const more = quick.getByRole('button', { name: 'More actions' })
    if ((await more.getAttribute('aria-expanded')) === 'false') await more.click()
    await quick.getByRole('button', { name: /Command palette/ }).click()
    assert.equal(await page.evaluate(() => window.accountControls.actor()), 'owner.test')
    await palette.fill('Create poll')
    await page.locator('[data-palette-item="poll"]').click()
  }
  await openPoll()
  const question = page.getByPlaceholder('What do you want to ask?')
  await question.fill('Lunch?')
  await page.keyboard.press('Control+k')
  assert.equal(await page.evaluate(() => window.accountControls.actor()), 'shown.test')
  await page.keyboard.press('Control+k')
  assert.equal(await question.inputValue(), 'Lunch?')
  await page.getByLabel('Option 1', { exact: true }).fill('Soup')
  await page.getByLabel('Option 2', { exact: true }).fill('Sandwich')
  const postPoll = page.getByRole('button', { name: 'Post poll' })
  for (const width of [1280, 390]) {
    await page.setViewportSize({ width, height: 844 })
    await page.evaluate(() => window.accountControls.channelFeatures({ polls: false }))
    await page.getByText('Polls are turned off in this channel', { exact: true }).waitFor()
    assert.equal(await postPoll.isDisabled(), true)
    assert.equal(await question.inputValue(), 'Lunch?')
    await page.evaluate(() => window.accountControls.channelFeatures({}))
    assert.equal(await postPoll.isEnabled(), true)
  }
  await page.setViewportSize({ width: 1280, height: 900 })
  await page.getByRole('button', { name: 'Post poll' }).click()
  assert.equal(await page.locator('body').getAttribute('data-post'), 'owner.test/thread/12')
  await page.evaluate(() => window.accountControls.replacePoll())
  await question.fill('Replacement')
  await page.evaluate(() => window.accountControls.finishPost())
  assert.equal(await question.inputValue(), 'Replacement')
  await page
    .getByRole('dialog', { name: 'Create poll' })
    .getByRole('button', { name: 'Cancel' })
    .click()

  const selected = () => page.evaluate(() => window.accountControls.selected())
  const mainRow = messages.locator('[data-mid="12"]')
  await messages.getByRole('button', { name: 'Select messages' }).click()
  await messages.getByRole('checkbox', { name: 'Select message' }).click()
  assert.deepEqual(await selected(), [null, { scope: 'c1', ids: [12], all: false, ranging: false }])
  await messages
    .getByRole('toolbar', { name: 'Selected messages' })
    .getByRole('button', { name: 'Stop selecting' })
    .click()
  await mainRow.getByText('Root message', { exact: true }).click({ modifiers: ['Control'] })
  assert.deepEqual((await selected())[1]?.ids, [12])
  await page.keyboard.press('Control+Shift+s')
  assert.deepEqual(await selected(), [null, null])
  await page.locator('[data-thread-panel] button').first().focus()
  await page.keyboard.press('Control+Shift+s')
  await page.keyboard.press('Control+a')
  assert.deepEqual(await selected(), [null, { scope: 't12', ids: [], all: true, ranging: false }])
  await page.keyboard.press('Control+Shift+s')
  await messages.getByRole('button', { name: 'Cancel', exact: true }).click()
  assert.equal(await page.locator('body').getAttribute('data-cancel'), 'owner.test/6')

  await page.setViewportSize({ width: 420, height: 900 })
  await page.keyboard.press('Control+Shift+s')
  await messages.getByRole('button', { name: 'Select range' }).click()
  await mainRow.getByText('Root message', { exact: true }).click()
  assert.deepEqual(await selected(), [null, { scope: 'c1', ids: [12], all: false, ranging: true }])
  await messages.getByRole('button', { name: 'Stop selecting' }).last().click()
  await page.setViewportSize({ width: 1280, height: 900 })

  for (const writable of [true, false]) {
    await page.evaluate(writable => window.accountControls.writable(writable), writable)
    for (const row of [mainRow, page.locator('[data-thread-panel] [data-mid="13"]')]) {
      await row.locator('p').first().click({ button: 'right' })
      const menu = page.getByRole('menu')
      await menu.waitFor()
      assert.equal(
        await menu.getByRole('button', { name: 'Add reaction' }).count(),
        writable ? 1 : 0
      )
      await page.keyboard.press('Escape')
    }
  }
  await openPoll()
  await page.keyboard.press('Control+k')
  await page.evaluate(() => window.accountControls.disposeOwner())
  await question.waitFor({ state: 'detached' })
  assert.equal(await page.evaluate(() => window.accountControls.actor()), 'shown.test')
  await homeAccounts(page)
  assert.deepEqual(errors, [])
  console.log(
    'Passed two-account palette, Home strip, badge and avatar alignment, remote composer, poll lifetime, shortcut guards, selection controls and reaction headers'
  )
} finally {
  await browser.close()
}
