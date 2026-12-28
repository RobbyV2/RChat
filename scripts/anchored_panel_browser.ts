// Run with bun scripts/anchored_panel_browser.ts and Playwright Chromium installed.
import assert from 'node:assert/strict'
import { fileURLToPath } from 'node:url'
import postcss from 'postcss'
import tailwind from '@tailwindcss/postcss'
import { chromium, type Locator } from 'playwright-core'
import { checkSheetEntry } from './browser_sheet'

async function pull(target: Locator, distance: number) {
  await target.dispatchEvent('touchstart', { touches: [{ identifier: 1, clientY: 20 }] })
  await target.dispatchEvent('touchmove', {
    touches: [{ identifier: 1, clientY: 20 + distance }],
  })
}

const entry = fileURLToPath(
  new URL('../apps/web/app/lib/__tests__/browser/anchored_panel.tsx', import.meta.url)
)
const bundle = await Bun.build({
  entrypoints: [entry],
  target: 'browser',
  external: ['/fonts/*'],
  define: { 'process.env.NODE_ENV': '"production"', 'process.env': '{}' },
})
if (!bundle.success) throw new AggregateError(bundle.logs, 'Cannot build panel fixture')
const js = await bundle.outputs[0].text()
const WIDE = { width: 1000, height: 700 }
const NARROW = { width: 400, height: 700 }
const browser = await chromium.launch()
try {
  const page = await browser.newPage({ viewport: WIDE })
  page.setDefaultTimeout(5000)
  const errors: Error[] = []
  page.on('pageerror', error => errors.push(error))
  await page.route('**/*', route => {
    const url = new URL(route.request().url())
    if (url.pathname === '/')
      return route.fulfill({
        contentType: 'text/html',
        body: '<body><script type="module" src="/bundle.js"></script></body>',
      })
    if (url.pathname === '/bundle.js')
      return route.fulfill({ contentType: 'application/javascript', body: js })
    return route.abort()
  })
  await page.goto('https://panel.test/')
  const opener = page.getByRole('button', { name: 'Open' })
  const panel = page.getByRole('dialog', { name: 'Panel' })
  const inner = page.getByRole('dialog', { name: 'Inner' })
  const look = () =>
    page.evaluate(() => {
      const el = document.querySelector('[role="dialog"][aria-label="Panel"]')
      const active = document.activeElement
      return {
        same: el?.hasAttribute('data-first') ?? false,
        mode: el?.querySelector('output')?.textContent ?? null,
        modal: el?.getAttribute('aria-modal') ?? null,
        text: el?.querySelector('input')?.value ?? null,
        count: el?.querySelector('button')?.textContent ?? null,
        focus: !active
          ? null
          : active === el
            ? 'panel'
            : el?.contains(active)
              ? 'inside'
              : (active.textContent ?? ''),
      }
    })

  await opener.click()
  await panel.waitFor()
  assert.equal((await look()).focus, 'panel')
  await panel.evaluate(el => el.setAttribute('data-first', ''))
  await page.getByRole('textbox', { name: 'Text' }).fill('kept text')
  await page.getByRole('button', { name: 'Pressed 0' }).click()
  const kept = { same: true, text: 'kept text', count: 'Pressed 1', focus: 'inside' }
  assert.deepEqual(await look(), { ...kept, mode: 'floating', modal: null })
  await page.setViewportSize(NARROW)
  await page.getByText('sheet', { exact: true }).waitFor()
  assert.deepEqual(await look(), { ...kept, mode: 'sheet', modal: 'true' })
  await page.setViewportSize(WIDE)
  await page.getByText('floating', { exact: true }).waitFor()
  assert.deepEqual(await look(), { ...kept, mode: 'floating', modal: null })

  await page.getByRole('button', { name: 'More' }).click()
  await inner.waitFor()
  await page.keyboard.press('Escape')
  await inner.waitFor({ state: 'detached' })
  assert.equal(await panel.count(), 1)
  assert.equal(await page.evaluate(() => document.activeElement?.textContent), 'More')
  await page.keyboard.press('Escape')
  await panel.waitFor({ state: 'detached' })
  assert.equal(await page.evaluate(() => document.activeElement?.textContent), 'Open')

  await opener.click()
  await panel.waitFor()
  await page.locator('[data-outside]').click()
  await panel.waitFor({ state: 'detached' })

  await opener.click()
  await panel.waitFor()
  await opener.click()
  await panel.waitFor({ state: 'detached' })
  assert.equal(await panel.count(), 0)

  const base = fileURLToPath(new URL('../apps/web', import.meta.url))
  const from = base + '/app/globals.css'
  const { css } = await postcss([tailwind({ base })]).process(await Bun.file(from).text(), { from })
  await page.addStyleTag({ content: css })
  await page.setViewportSize(NARROW)
  await page.emulateMedia({ reducedMotion: 'reduce' })
  await checkSheetEntry(panel, () => opener.click(), 'instant')
  await page.locator('[data-sheet]:focus').waitFor({ state: 'attached' })
  const input = panel.locator('input')
  await pull(input, 120)
  await input.dispatchEvent('touchend')
  assert.equal(await panel.count(), 1)
  const grip = panel.locator('[data-sheet-grip]')
  await pull(grip, 120)
  await grip.dispatchEvent('touchend')
  await panel.waitFor({ state: 'detached' })
  assert(await opener.evaluate(el => el === document.activeElement))

  await page.emulateMedia({ reducedMotion: 'no-preference' })
  const pause = await page.addStyleTag({ content: '[data-sheet] { animation-play-state: paused }' })
  await opener.click()
  const start = await panel.evaluate(el => {
    const input = el.querySelector('input')!
    input.focus()
    input.scrollIntoView({ block: 'nearest' })
    const slide = el.getAnimations()[0]
    slide.currentTime = Number(slide.effect!.getComputedTiming().duration) / 2
    return { y: el.getBoundingClientRect().top, scroll: el.parentElement!.scrollTop }
  })
  assert.equal(start.scroll, 0)
  // A drag begun during entry should move the panel with the finger immediately.
  await pull(grip, 40)
  await page.waitForFunction(y => {
    const panel = document.querySelector('[data-sheet]')
    return panel && Math.abs(panel.getBoundingClientRect().top - y) < 1
  }, start.y + 40)
  await grip.dispatchEvent('touchcancel')
  await page.waitForFunction(
    () => !document.querySelector<HTMLElement>('[data-sheet]')?.style.translate
  )
  await pause.evaluate(el => el.remove())
  await page.keyboard.press('Escape')
  await panel.waitFor({ state: 'detached' })

  // A pointer starting on the grip keeps control after leaving its hit area.
  await checkSheetEntry(panel, () => opener.press('Enter'))
  const handle = await grip.boundingBox()
  assert(handle)
  const x = handle.x + handle.width / 2
  const y = handle.y + handle.height / 2
  await page.mouse.move(x, y)
  await page.mouse.down()
  await page.mouse.move(x, y + 100, { steps: 5 })
  await page.mouse.up()
  await panel.waitFor({ state: 'detached' })
  assert(await opener.evaluate(el => el === document.activeElement))

  for (const width of [840, 390]) {
    await page.setViewportSize({ width, height: 300 })
    await page.locator('[data-topic]').click()
    const topic = page.getByRole('dialog', { name: 'Garden' })
    await topic.waitFor()
    assert(
      await topic.locator('p').evaluate(text => {
        const body = text.parentElement!
        return getComputedStyle(body).flexBasis === 'auto' && body.scrollHeight <= body.clientHeight
      }),
      'A short topic should open at its natural height'
    )
    await page.keyboard.press('Escape')
    await topic.waitFor({ state: 'detached' })

    await page.getByRole('button', { name: /Connection details/ }).click()
    const stats = page.getByRole('dialog', { name: 'Connection' })
    await stats.waitFor()
    assert(
      await stats.evaluate(el => {
        if (getComputedStyle(el).overflowY !== 'auto' || el.scrollHeight <= el.clientHeight)
          return false
        el.scrollTop = el.scrollHeight
        const last = el.querySelector('[data-call-people]')!.lastElementChild!
        return last.getBoundingClientRect().bottom <= el.getBoundingClientRect().bottom + 1
      }),
      'The last participant should be reachable in a short window'
    )
    if (width === 390) {
      // A swipe that begins in a scrolled list belongs to the list. At the top, a
      // second swipe on the same content dismisses the whole sheet.
      const content = stats.locator('[data-call-people]')
      await pull(content, 120)
      await content.dispatchEvent('touchend')
      assert.equal(await stats.count(), 1)
      await stats.evaluate(el => (el.scrollTop = 0))
      await pull(content, 120)
      await content.dispatchEvent('touchend')
    } else await page.keyboard.press('Escape')
    await stats.waitFor({ state: 'detached' })
  }
  assert.deepEqual(errors, [])
  console.log(
    'An anchored panel keeps its node and state across modes, closes on Esc from the top down, on a press outside and by its anchor, and gives focus back.'
  )
} finally {
  await browser.close()
}
