// Run with bun scripts/account_palette_browser.ts and Playwright Chromium installed.
import assert from 'node:assert/strict'
import { fileURLToPath } from 'node:url'
import postcss from 'postcss'
import tailwind from '@tailwindcss/postcss'
import { chromium, type Page } from 'playwright-core'
import { browserFixture } from './browser_fixture'
import { checkSheetEntry, pullSheetDown } from './browser_sheet'

const js = await browserFixture('account_palette')
const web = fileURLToPath(new URL('../apps/web', import.meta.url))
const stylesheet = web + '/app/globals.css'
const { css } = await postcss([tailwind({ base: web })]).process(
  await Bun.file(stylesheet).text(),
  {
    from: stylesheet,
  }
)

async function checkClose(
  page: Page,
  width: number,
  theme: string,
  motion: string,
  view: 'choices' | 'list' | 'spoiler' = 'choices'
) {
  await page.setViewportSize({ width, height: width === 390 ? 844 : 800 })
  await page.goto(`https://shown.test/?results&grouped&motion=${motion}&theme=${theme}`)
  if (motion !== 'off')
    await page.locator(`:root[data-motion="${motion}"]`).waitFor({ state: 'attached' })
  const opener = page
    .getByRole('region', { name: 'Shown' })
    .getByRole('button', { name: 'Command palette' })
  const palette = page.getByRole('dialog', { name: 'Command palette' })
  if (width === 390) {
    await checkSheetEntry(palette, () => opener.tap(), motion === 'off' ? 'instant' : 'slide')
    assert(
      await palette.locator('[data-palette-input]').evaluate(el => el === document.activeElement)
    )
  } else await opener.press('Control+k')

  // The results list now contains a native select. Motion never copies native
  // selects, so also exercise a real choice dialog with a copyable combobox.
  if (view === 'list') await palette.locator('select').waitFor({ state: 'attached' })
  else {
    await palette.locator('[data-palette-input]').fill('>Profile pictures')
    await palette
      .getByRole('option', { name: /Profile pictures/ })
      .first()
      .click()
    await palette.getByPlaceholder('Filter choices').waitFor()
  }
  const measurement = await palette.evaluateHandle(async (panel, spoiler) => {
    await Promise.all(panel.getAnimations().map(animation => animation.finished))
    const center = (el: Element) => {
      const box = el.getBoundingClientRect()
      return box.left + box.width / 2
    }
    const open = center(panel)
    const bounds = panel.getBoundingClientRect()
    const overlay = panel.parentElement!.getBoundingClientRect()
    const clipped = Math.max(0, overlay.top - bounds.top, bounds.bottom - overlay.bottom)
    const field = panel.querySelector('input')
    if (field) field.value = 'Private palette query'
    if (spoiler) {
      const hidden = document.createElement('span')
      hidden.dataset.spoiler = 'hidden'
      hidden.textContent = 'Private spoiler'
      panel.append(hidden)
    }
    let exit: number | null = null
    let interactive = false
    const observer = new MutationObserver(() => {
      interactive ||= [...document.querySelectorAll('[data-motion-exit]')].some(el =>
        el.textContent?.includes('Private spoiler')
      )
      const copy = document.querySelector('[data-motion-exit="panel"][inert]')
      if (!copy) return
      exit = center(copy)
      const live = [
        '[id]',
        '[role]',
        '[tabindex]',
        '[data-palette]',
        '[href]',
        '[autofocus]',
        'input',
        '[aria-modal]',
        'button',
        'label',
        'a',
        '[value]',
        '[data-tooltip]',
        '[contenteditable]',
      ].join(',')
      interactive ||=
        copy.matches(live) ||
        !!copy.querySelector(live) ||
        copy.outerHTML.includes('Private palette query')
    })
    observer.observe(document.body, { childList: true })
    return () => {
      observer.disconnect()
      return { open, exit, interactive, clipped }
    }
  }, view === 'spoiler')
  if (view === 'list') await page.keyboard.press('Escape')
  else if (theme === 'dark')
    await palette.getByRole('button', { name: 'Close command palette' }).click()
  else await page.locator('[data-backdrop]').click({ position: { x: 5, y: 5 } })
  await page.locator('[data-palette]').waitFor({ state: 'detached' })
  await page.locator('[data-motion-exit]').first().waitFor({ state: 'detached' })
  const { open, exit, interactive, clipped } = await measurement.evaluate(read => read())
  assert(clipped <= 0.5, `The settled palette is clipped by ${clipped}px`)
  assert.equal(interactive, false)
  const focused = await opener.evaluate(el => el === document.activeElement)
  console.log(
    `${width} ${theme} ${motion}: open center ${open}, exit center ${exit}, opener focused ${focused}`
  )
  assert(Math.abs(open - width / 2) < 0.5)
  if (motion === 'off' || view !== 'choices') assert.equal(exit, null)
  else
    assert(
      exit !== null && Math.abs(exit - open) < 0.5,
      `Palette center moved from ${open} to ${exit}`
    )
  assert(focused)
}

async function checkPhoneKeyboard(page: Page) {
  await page.emulateMedia({ reducedMotion: 'reduce' })
  await page.goto('https://shown.test/?results&grouped&motion=device')
  await page.locator(':root[data-motion-policy="off"]').waitFor({ state: 'attached' })
  const opener = page
    .getByRole('region', { name: 'Shown' })
    .getByRole('button', { name: 'Command palette' })
  const palette = page.getByRole('dialog', { name: 'Command palette' })
  const input = palette.locator('[data-palette-input]')
  await checkSheetEntry(palette, () => opener.tap(), 'instant')
  const editorTop = () => input.evaluate(el => el.getBoundingClientRect().top)
  const top = await editorTop()
  // The on-screen keyboard changes the usable app height, leaving the viewport intact.
  for (const height of [620, 480, 360]) {
    await page.evaluate(
      h => document.documentElement.style.setProperty('--app-height', h + 'px'),
      height
    )
    assert.equal(await editorTop(), top)
    assert.equal(await palette.evaluate(el => el.getBoundingClientRect().bottom), height)
  }
  await page.keyboard.insertText('>')
  const first = await input.getAttribute('aria-activedescendant')
  await page.keyboard.press('PageDown')
  const selected = palette.getByRole('listbox').getByRole('option', { selected: true })
  assert.notEqual(await selected.getAttribute('id'), first)
  assert.equal(await input.getAttribute('aria-activedescendant'), await selected.getAttribute('id'))
  assert(
    await selected.evaluate(el => {
      const { top, bottom } = el.getBoundingClientRect()
      const panel = el.closest('[data-sheet]')!.getBoundingClientRect()
      return top >= panel.top - 1 && bottom <= panel.bottom + 1
    })
  )
  assert(await input.evaluate(el => el === document.activeElement))
  await page.keyboard.insertText('Profile pictures')
  await palette
    .getByRole('option', { name: /Profile pictures/ })
    .first()
    .waitFor()
  assert.equal(await editorTop(), top)
  await page.evaluate(() => document.documentElement.style.removeProperty('--app-height'))
  await pullSheetDown(palette.getByText('Using', { exact: true }))
  await palette.waitFor({ state: 'detached' })
  assert(await opener.evaluate(el => el === document.activeElement))
}

async function configure(page: Page, errors: Error[]) {
  page.setDefaultTimeout(5000)
  page.on('pageerror', error => errors.push(error))
  await page.route('**/*', async route => {
    const { pathname: path, searchParams } = new URL(route.request().url())
    if (path === '/bundle.js')
      return route.fulfill({ contentType: 'application/javascript', body: js })
    if (/^\/wasm\/rchat_wasm(?:_bg\.wasm|(?:_js)?\.js)$/.test(path))
      return route.fulfill({
        path: fileURLToPath(new URL('../apps/web/public' + path, import.meta.url)),
        contentType: path.endsWith('.wasm') ? 'application/wasm' : 'application/javascript',
      })
    if (path !== '/') return route.fulfill({ json: [] })
    const style = searchParams.has('motion') ? `<style>${css}</style>` : ''
    const theme = searchParams.get('theme') === 'light' ? 'light' : 'dark'
    return route.fulfill({
      contentType: 'text/html',
      body: `<!doctype html><html data-theme="${theme}"><meta name="viewport" content="width=device-width">${style}<body><script type="module" src="/bundle.js"></script></body></html>`,
    })
  })
}

const browser = await chromium.launch()
try {
  const context = await browser.newContext()
  const page = await context.newPage()
  const errors: Error[] = []
  await configure(page, errors)
  const shown = page.getByRole('region', { name: 'Shown', exact: true })
  const owner = page.getByRole('region', { name: 'Owner', exact: true })
  await page.goto('https://shown.test/?new')
  const shortcuts = owner.getByText('Chat shortcuts', { exact: true })
  await shortcuts.waitFor()
  const tip = owner.locator('[data-tip]').first()
  assert.equal(await tip.isVisible(), false)
  await shortcuts.click()
  await tip.waitFor()
  assert(await shown.locator('[data-tip]').count())
  await owner.getByRole('button', { name: 'Dismiss tips' }).click()
  await page.locator('[data-tip]').first().waitFor({ state: 'detached' })
  await page.reload()
  await owner.getByRole('heading', { name: 'Get started', exact: true }).waitFor()
  assert.equal(await page.locator('[data-tip]').count(), 0)
  await page.goto('https://shown.test/')
  const clearHistory = owner.getByRole('button', { name: 'Clear request history' })
  await clearHistory.click()
  assert(await clearHistory.isDisabled())
  assert(await shown.getByRole('button', { name: 'Clear request history' }).isEnabled())
  const forget = owner.getByRole('button', { name: 'Forget recent commands' })
  await forget.click()
  assert(await forget.isDisabled())
  assert(await shown.getByRole('button', { name: 'Forget recent commands' }).isEnabled())

  assert.equal(await page.locator('[data-tip]').count(), 0)
  await owner.getByRole('button', { name: 'Got it', exact: true }).click()
  assert.equal(await owner.locator('[data-filter-note]').count(), 0)
  assert.equal(await shown.locator('[data-filter-note]').count(), 1)
  await owner.locator('[data-recent]').click({ button: 'right' })
  await page.getByRole('menuitem', { name: 'Remove from Jump back in', exact: true }).click()
  assert.equal(await owner.locator('[data-recent]').count(), 0)
  assert.equal(await shown.locator('[data-recent]').count(), 1)

  const ownerMessages = owner
    .locator('[data-index-size] dt', { hasText: 'Messages' })
    .locator('+ dd')
  const shownMessages = shown
    .locator('[data-index-size] dt', { hasText: 'Messages' })
    .locator('+ dd')
  assert.equal(await ownerMessages.textContent(), '1')
  await owner.getByRole('button', { name: 'Clear index' }).click()
  await owner.getByText('Index cleared', { exact: true }).waitFor()
  assert.equal(await ownerMessages.textContent(), '0')
  assert.equal(await shownMessages.textContent(), '1')
  await owner.getByRole('radio', { name: 'Off', exact: true }).click()
  assert.equal(await owner.getByRole('radio', { name: 'Off' }).getAttribute('aria-checked'), 'true')
  assert.equal(
    await shown.getByRole('radio', { name: 'Loaded only' }).getAttribute('aria-checked'),
    'true'
  )

  // A second tab restores only the background account's persisted history.
  const otherTab = await page.context().newPage()
  await otherTab.route('**/*', route =>
    route.fulfill({ contentType: 'text/html', body: '<body></body>' })
  )
  await otherTab.goto('https://shown.test/')
  await otherTab.evaluate(() => {
    const key = 'rchat_api_history:reader'
    localStorage.setItem(key + '@owner.test', localStorage.getItem(key)!)
  })
  await clearHistory.click()
  assert(await clearHistory.isDisabled())
  await page.goto('https://shown.test/?results')
  await owner.getByRole('radio', { name: 'Loaded only', exact: true }).click()
  await page.keyboard.press('Control+k')
  const input = page.locator('[data-palette-input]')
  await input.fill('Hidden notebook')
  await page.getByRole('option', { name: /Search the server/ }).waitFor()
  assert.equal(await page.locator('[data-palette-item="thread_14"]').count(), 0)
  await input.fill('Willow')
  const dm = page.locator('[data-palette-item="dm_72"]')
  await dm.locator('[data-masked-word]').waitFor()
  assert.equal(await page.locator('[data-palette-owner]').count(), 0)
  assert.doesNotMatch((await dm.textContent()) ?? '', /Willow/)
  await dm.hover()
  await input.press('Alt+Enter')
  await dm.getByText('Willow', { exact: true }).waitFor()
  await input.press('Enter')
  assert.equal(await page.locator('body').getAttribute('data-selection'), 'owner/dm/72')
  assert.equal(await page.locator('body').getAttribute('data-foreground'), 'selected')
  await page.keyboard.press('Control+k')
  await input.fill('Rocket notebook')
  await page.locator('[data-palette-item^="message_"]').first().click()
  assert.equal(await page.locator('body').getAttribute('data-selection'), 'owner/message/37')
  await page.goto('https://shown.test/?results&grouped')
  const foreignRequests: string[] = []
  let foreignHost = 'shown.test'
  page.on('request', r => {
    const url = new URL(r.url())
    if (url.host === foreignHost && url.pathname.startsWith('/api/'))
      foreignRequests.push(url.pathname)
  })
  await owner.getByRole('button', { name: 'Command palette', exact: true }).click()
  await input.fill('>Switch to')
  for (const host of ['shown.test', 'owner.test']) {
    await page.getByRole('option', { name: 'Switch to Reader on ' + host }).waitFor()
    await page.getByRole('option', { name: 'Switch to Field on ' + host }).waitFor()
  }
  const activeId = () => input.getAttribute('aria-activedescendant')
  const start = await activeId()
  assert(start)
  for (const key of ['ArrowDown', 'PageDown', 'Enter', 'Escape']) {
    const handled = await input.evaluate(
      (el, key) =>
        !el.dispatchEvent(
          new KeyboardEvent('keydown', {
            key,
            bubbles: true,
            isComposing: true,
            cancelable: true,
          })
        ),
      key
    )
    assert.equal(handled, false)
    assert.equal(await activeId(), start)
  }
  await input.press('ArrowDown')
  assert.notEqual(await activeId(), start)
  await input.press('ArrowUp')
  assert.equal(await activeId(), start)
  const filters = page.getByRole('toolbar', { name: 'Narrow the search' })
  assert.equal(await filters.locator('button[tabindex="0"]').count(), 1)
  await input.press('Tab')
  assert(
    await filters
      .getByRole('button', { name: /Commands/ })
      .evaluate(el => el === document.activeElement)
  )
  await page.keyboard.press('ArrowLeft')
  assert(
    await filters
      .getByRole('button', { name: /People/ })
      .evaluate(el => el === document.activeElement)
  )
  assert.equal(await input.inputValue(), '>Switch to')
  await page.keyboard.press('Home')
  await page.keyboard.press('Enter')
  assert.equal(await input.inputValue(), '#Switch to')
  assert(await input.evaluate(el => el === document.activeElement))
  await input.fill('#Hidden notebook')
  const thread = page.locator('[data-palette-item="thread_14"]')
  await thread.waitFor()
  await page
    .getByRole('button', { name: 'Block thread author' })
    .evaluate(el => (el as HTMLButtonElement).click())
  await thread.waitFor({ state: 'detached' })
  assert.doesNotMatch(await page.getByRole('listbox').innerText(), /Hidden notebook/)
  await input.fill('Willow')
  const foreign = page
    .getByRole('group', { name: /reader · shown.test · Go to/ })
    .getByRole('option')
  await foreign.locator('[data-masked-word]').waitFor()
  assert.doesNotMatch((await foreign.textContent()) ?? '', /Willow/)
  await foreign.hover()
  await page.getByText('Alt+Enter Show masked text').waitFor()
  await input.press('Alt+Enter')
  await foreign.getByText('Willow', { exact: true }).waitFor()
  await input.press('Escape')
  foreignHost = 'owner.test'
  await shown.getByRole('button', { name: 'Command palette', exact: true }).click()
  await input.fill('Willow')
  const search = page.locator('[data-palette-item="search_server"]')
  await search.hover()
  await input.press('Alt+Enter')
  assert.doesNotMatch(await search.innerText(), /Willow/)
  assert.equal(await search.locator('[data-masked-word]').count(), 0)
  assert.equal(await page.locator('body').getAttribute('data-selection'), null)
  assert.deepEqual(foreignRequests, [])
  const phone = await browser.newPage({ hasTouch: true, viewport: { width: 390, height: 844 } })
  await configure(phone, errors)
  for (const width of [1280, 390])
    for (const theme of ['dark', 'light'])
      for (const motion of ['subtle', 'lively', 'off'])
        await checkClose(width === 390 ? phone : page, width, theme, motion)
  await checkClose(page, 1280, 'dark', 'subtle', 'spoiler')
  await checkClose(phone, 390, 'dark', 'subtle', 'list')
  await checkPhoneKeyboard(phone)
  assert.deepEqual(errors, [])
  console.log(
    'Passed account palette settings, blocked threads, foreground selection, same-brand Switch rows and single/foreign filtered-word reveal'
  )
} finally {
  await browser.close()
}
