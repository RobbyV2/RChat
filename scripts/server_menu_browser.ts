// Run with bun scripts/server_menu_browser.ts. BROWSER=webkit or firefox selects another engine.
import assert from 'node:assert/strict'
import { fileURLToPath } from 'node:url'
import postcss from 'postcss'
import tailwind from '@tailwindcss/postcss'
import { chromium, firefox, webkit, type Locator, type Page } from 'playwright-core'
import { browserFixture } from './browser_fixture'
import { serveBrowserCrypto } from './browser_crypto'

const js = await browserFixture('settings_dialogs')
const base = fileURLToPath(new URL('../apps/web', import.meta.url))
const from = base + '/app/globals.css'
const { css } = await postcss([tailwind({ base })]).process(await Bun.file(from).text(), { from })

async function checkHeader(button: Locator, guest = false) {
  const edges = await button.evaluate(el => {
    const header = el.closest('header')!
    const frame = header.getBoundingClientRect()
    const title = el.getBoundingClientRect()
    const actions = header.querySelector('button:not(h2 *)')?.getBoundingClientRect()
    const wrapped = actions && actions.top >= title.bottom
    const right = actions && !wrapped ? title.right : frame.right
    const bottom = wrapped ? title.bottom : frame.bottom - 1
    const hit = [frame.left + 1, right - 1].every(x =>
      [frame.top + 1, bottom - 1].every(y => el.contains(document.elementFromPoint(x, y)))
    )
    return { hit, actions: !!actions, frame, title }
  })
  if (guest) assert(!edges.actions)
  assert(edges.hit, JSON.stringify(edges))
}

async function checkSidebars(page: Page, touch: boolean, zoom = 1) {
  for (const part of ['events', 'none', 'peer', 'dm']) {
    await page.goto(`https://shown.test/?${part}#sidebar/${part}`)
    const sidebar = page.locator('aside').first()
    const first = sidebar.locator('button:not(header *)').first()
    await first.waitFor()
    if (zoom !== 1)
      await page.evaluate(scale => {
        document.documentElement.style.fontSize = 16 * scale + 'px'
      }, zoom)
    if (part !== 'dm') await checkHeader(sidebar.locator('header h2 button'))
    if (!touch) {
      await first.hover()
      // A tall P2P title fills the entire header. Its focus ring must stay inside.
      await page.keyboard.press('Tab')
      const opener = sidebar.getByRole('button').first()
      await opener.focus()
      assert(
        await opener.evaluate(node => {
          const style = getComputedStyle(node)
          return (
            node.matches(':focus-visible') &&
            parseFloat(style.outlineWidth) > 0 &&
            parseFloat(style.outlineOffset) < 0
          )
        }),
        part
      )
    }
    const edges = await sidebar.evaluate(el => {
      const box = (node: Element) => node.getBoundingClientRect()
      const header = el.querySelector('header')
      const rows = el.querySelectorAll('button:not(header *)')
      const first = box(rows[0])
      // At double text size the create buttons can wrap below the Channels heading.
      const toolbar = el.querySelector('[aria-label="Create channel"]')?.closest('div')
      const list = el.querySelector<HTMLElement>('[data-drag-scope]')!
      const top = header ? box(header).bottom : box(el).top
      const gaps = []
      const events = rows[0].hasAttribute('data-server-events')
      if (events || !toolbar) gaps.push(first.top - top)
      if (toolbar) {
        const actions = box(toolbar)
        gaps.push(actions.top - (events ? first.bottom : top))
        gaps.push(box(list.querySelector('button')!).top - actions.bottom)
      }
      list.scrollTop = list.scrollHeight
      return {
        gaps,
        events,
        bottom: box(el).bottom - box(rows[rows.length - 1]).bottom,
        overflow: Math.max(el.scrollWidth - el.clientWidth, list.scrollWidth - list.clientWidth),
        scrolled: list.scrollTop > 0,
        height: first.height,
      }
    })
    const detail = part + ' ' + JSON.stringify(edges)
    assert.equal(edges.events, part === 'events', detail)
    assert.equal(edges.gaps.length, part === 'dm' ? 1 : part === 'events' ? 3 : 2, detail)
    assert(
      edges.gaps.every(gap => Math.abs(gap - 8 * zoom) <= 1),
      detail
    )
    assert(edges.scrolled && edges.bottom >= 8 * zoom - 1 && edges.overflow <= 1, detail)
    if (touch) assert(edges.height >= 44, detail)
  }
}

// An offscreen sheet still passes Playwright's visibility test. Check the first
// row before any action can scroll it into view and hide a placement fault.
async function checkMenu(menu: Locator, touch: boolean, sheet: boolean) {
  await menu.and(menu.page().locator(sheet ? '[data-sheet]' : '.app-menu')).waitFor()
  const visible = await menu.evaluate(async el => {
    await Promise.allSettled(el.getAnimations().map(a => a.finished))
    const view = visualViewport!
    const panel = el.getBoundingClientRect()
    const row = el.querySelector<HTMLElement>('[data-menu-item]')!
    const box = row.getBoundingClientRect()
    const center = document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2)
    return {
      sheet: el.hasAttribute('data-sheet'),
      hit: row.contains(center),
      height: box.height,
      clip: Math.max(
        Math.max(32, view.offsetTop) - panel.top,
        panel.bottom - view.offsetTop - view.height,
        view.offsetLeft - panel.left,
        panel.right - view.offsetLeft - view.width
      ),
    }
  })
  const details = JSON.stringify(visible)
  assert(visible.clip <= 1 && visible.hit, details)
  assert.equal(visible.sheet, sheet, details)
  if (touch) assert(visible.height >= 44, details)
}

const engine = process.env.BROWSER ?? 'chromium'
const browser = await ({ chromium, firefox, webkit }[engine] ?? chromium).launch({
  executablePath: process.env[engine.toUpperCase() + '_PATH'],
})
try {
  for (const [width, height, touch] of [
    [950, 668, true],
    [390, 844, true],
    [1280, 800, false],
  ] as const) {
    const page = await browser.newPage({
      viewport: { width, height },
      hasTouch: touch,
      isMobile: touch && engine !== 'firefox',
    })
    page.setDefaultTimeout(5000)
    page.setDefaultNavigationTimeout(30000)
    const errors: Error[] = []
    page.on('pageerror', error => errors.push(error))
    await page.route('**/*', route => {
      const path = new URL(route.request().url()).pathname
      if (path === '/bundle.js')
        return route.fulfill({ contentType: 'application/javascript', body: js })
      if (path === '/')
        return route.fulfill({
          contentType: 'text/html',
          body: `<!doctype html><html><meta name="viewport" content="width=device-width,initial-scale=1"><style>${css}</style><body><script type="module" src="/bundle.js"></script></body></html>`,
        })
      return route.abort()
    })
    await serveBrowserCrypto(page)
    await checkSidebars(page, touch)
    if (width === 390) {
      await page.setViewportSize({ width: 320, height: 568 })
      await checkSidebars(page, touch, 2)
      await page.setViewportSize({ width, height })
    }
    await page.goto('https://shown.test/?guest#menus/guest')
    const guest = page.locator('[data-tooltip="Server menu"]')
    for (const theme of ['dark', 'light', 'black']) {
      await page.evaluate(theme => (document.documentElement.dataset.theme = theme), theme)
      await checkHeader(guest, true)
      if (!touch) {
        await page.mouse.move(width - 1, 1)
        const color = () => guest.evaluate(el => getComputedStyle(el).backgroundColor)
        const idle = await color()
        await guest.hover({ position: { x: 1, y: 1 } })
        assert.notEqual(await color(), idle)
      }
    }
    await page.goto('https://shown.test/?anim#menus')
    const press = (el: Locator) => (touch ? el.tap() : el.click())
    const menu = page.getByRole('menu', { name: 'Actions' })
    // A fold or rotation can finish before the visual viewport reports the new height.
    if (touch)
      await page.evaluate(
        h => document.documentElement.style.setProperty('--app-height', h + 'px'),
        height * 2
      )
    for (const title of ['Server menu', 'Room menu']) {
      const banner = page.locator(`[data-tooltip="${title}"]`)
      const arrow = banner.locator('.lucide-chevron-down')
      await press(arrow)
      await checkMenu(menu, touch, width === 390)
      const mute = page.getByRole('menuitem', { name: 'Mute Server' })
      if (touch) {
        await mute.tap()
        const choices = page.getByRole('menu', { name: 'Mute Server' })
        await checkMenu(choices, true, width === 390)
        if (width === 950 && title === 'Server menu') {
          await page.setViewportSize({ width: 390, height: 844 })
          await checkMenu(choices, true, true)
          await page.setViewportSize({ width, height })
          await checkMenu(choices, true, false)
        }
        assert.equal(await page.getByRole('menu').count(), 1)
        await choices.getByRole('button', { name: 'Back' }).tap()
        await mute.waitFor()
        await mute.tap()
      } else {
        await mute.hover()
        await page.getByRole('menu', { name: 'Mute Server' }).waitFor()
        assert.equal(await page.getByRole('menu').count(), 2)
      }
      await press(page.getByRole('menuitem', { name: '15 minutes' }))
      await page.getByRole('menu').waitFor({ state: 'detached' })
      if (touch) await banner.tap()
      else await banner.press('ArrowDown')
      await page.getByRole('menuitem', { name: 'Unmute Server' }).waitFor()
      await page.keyboard.press('Escape')
      await menu.waitFor({ state: 'detached' })
      await page.locator('[data-motion-exit]').first().waitFor({ state: 'detached' })
    }
    if (width === 950 && engine === 'chromium') {
      const session = await page.context().newCDPSession(page)
      await session.send('Emulation.setPageScaleFactor', { pageScaleFactor: 2.5 })
      await page.locator('[data-tooltip="Server menu"]').tap()
      await checkMenu(menu, true, false)
      await session.detach()
    }
    assert.deepEqual(errors, [])
    await page.close()
    console.log(`${engine} hosted and P2P server menus passed at ${width}×${height}`)
  }
} finally {
  await browser.close()
}
