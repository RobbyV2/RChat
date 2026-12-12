// Run with bun scripts/account_controls_browser.ts and Playwright Chromium installed.
import assert from 'node:assert/strict'
import { fileURLToPath } from 'node:url'
import { chromium } from 'playwright-core'

const bundle = await Bun.build({
  entrypoints: ['apps/web/app/lib/__tests__/browser/account_controls.tsx'],
  target: 'browser',
  define: { 'process.env.NODE_ENV': '"production"', 'process.env': '{}' },
})
if (!bundle.success) throw new AggregateError(bundle.logs, 'Cannot build account controls fixture')
const js = await bundle.outputs[0].text()
const browser = await chromium.launch()
try {
  const context = await browser.newContext()
  const page = await context.newPage()
  page.setDefaultTimeout(5000)
  const errors: Error[] = []
  page.on('pageerror', error => {
    errors.push(error)
    console.error(error)
  })
  await page.route('**/*', async route => {
    const path = new URL(route.request().url()).pathname
    if (path === '/bundle.js')
      return route.fulfill({ contentType: 'application/javascript', body: js })
    if (/^\/wasm\/rust_next_wasm(?:_bg\.wasm|(?:_js)?\.js)$/.test(path))
      return route.fulfill({
        path: fileURLToPath(new URL('../apps/web/public' + path, import.meta.url)),
        contentType: path.endsWith('.wasm') ? 'application/wasm' : 'application/javascript',
      })
    if (path !== '/') return route.fulfill({ json: [] })
    return route.fulfill({
      contentType: 'text/html',
      body: '<body><script type="module" src="/bundle.js"></script></body>',
    })
  })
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
    await home
      .getByRole('button', { name: /Command palette/ })
      .filter({ hasText: 'Command palette' })
      .click()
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
  assert.deepEqual(errors, [])
  console.log(
    'Passed two-account palette, poll lifetime, shortcut guards, selection controls and reaction headers'
  )
} finally {
  await browser.close()
}
