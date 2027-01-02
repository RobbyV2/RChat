// Run with bun scripts/voice_layout_browser.ts. BROWSER=webkit or firefox selects another engine.
// Use --viewport for the fold, keyboard and safe-area cases alone.
import assert from 'node:assert/strict'
import { fileURLToPath } from 'node:url'
import postcss from 'postcss'
import tailwind from '@tailwindcss/postcss'
import { chromium, firefox, webkit, type Page } from 'playwright-core'
import { auditIssues, describeAudit } from '../apps/web/app/lib/layout_audit'
import { describeIssue, layoutIssues } from '../apps/web/app/lib/layout_check'
import { serveBrowserCrypto } from './browser_crypto'
import { browserFixture } from './browser_fixture'
import { measure } from './layout_audit_measure'

const js = await browserFixture('voice_layout')
const base = fileURLToPath(new URL('../apps/web', import.meta.url))
const from = base + '/app/globals.css'
const { css } = await postcss([tailwind({ base })]).process(await Bun.file(from).text(), { from })

const landscape = { width: 952, height: 669 }
const folded = { width: 390, height: 700 }
const insets = { top: 82, right: 18, bottom: 34, left: 12 }
const safeCss = css.replaceAll(
  /env\(safe-area-inset-(top|right|bottom|left)(?:,\s*0px)?\)/g,
  (_, edge: keyof typeof insets) => insets[edge] + 'px'
)

async function guestLayout(page: Page) {
  await page.goto('https://shown.test/?guest')
  const alert = page.locator('[data-banner][role="alert"]')
  const stage = page.locator('.voice-stage')
  const title = stage.getByText('No one is here yet')
  const reason = stage.getByText("Guests can't use voice in this server.")
  await Promise.all([alert, title, reason].map(el => el.waitFor()))
  for (const [width, height, channels = 240, members = 240] of [
    [320, 568],
    [390, 844],
    [767, 800],
    [768, 800],
    [844, 390],
    [1023, 800],
    [1024, 800],
    [1024, 800, 420, 420],
    [1280, 800],
    [1280, 800, 300, 200],
  ]) {
    await page.setViewportSize({ width, height })
    await page.evaluate(
      ({ channels, members }) => {
        const root = document.documentElement
        root.style.setProperty('--app-pane-channels', channels + 'px')
        root.style.setProperty('--app-pane-members', members + 'px')
      },
      { channels, members }
    )
    for (const theme of ['dark', 'light', 'black']) {
      await page.evaluate(theme => (document.documentElement.dataset.theme = theme), theme)
      assert.equal(await page.locator('[data-shell-nav]').isVisible(), width >= 768)
      assert.equal(
        await page.getByRole('complementary', { name: 'Members' }).isVisible(),
        width >= 1024
      )
      const centers = await Promise.all(
        [stage, title, reason, alert].map(async el => {
          const box = await el.boundingBox()
          assert(box)
          return box.x + box.width / 2
        })
      )
      assert(
        Math.max(...centers) - Math.min(...centers) <= 1,
        `${theme} ${width}: voice centers ${centers}`
      )
    }
  }
}

async function shellLayout(page: Page, mode: string) {
  await page.setViewportSize(landscape)
  await page.goto(`https://shown.test/?${mode}`)
  const text = mode === 'text'
  const action = text
    ? page.locator('textarea[data-composer]')
    : page.locator('.stage').getByRole('button', {
        name: mode === 'empty' ? 'Join voice' : 'Leave voice',
        exact: true,
      })
  await action.waitFor()
  const check = async (height: number, keyboard = false) => {
    const wide = page.viewportSize()!.width >= 768
    await page.evaluate(
      () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))
    )
    const bounds = await page.evaluate(() => {
      const root = document.documentElement
      const box = (selector: string) => document.querySelector(selector)?.getBoundingClientRect()
      const shell = box('[data-phone-shell]')!
      const layer = box('[data-test-layer]')!
      const nav = box('[data-server-rail]')!
      const pane = box('[data-pane-header]')!
      const tabs = box('[data-phone-nav]')
      window.scrollTo(0, root.scrollHeight)
      return {
        top: shell.top,
        bottom: shell.bottom,
        fixedTop: layer.top,
        fixedBottom: layer.bottom,
        left: nav.width ? nav.left : pane.left,
        right: innerWidth - pane.right,
        nav: nav.width ? nav.bottom : null,
        tabs: tabs?.height ? tabs.top : null,
        keyboard: root.hasAttribute('data-keyboard'),
        overflow: root.scrollHeight - root.clientHeight,
        scroll: scrollY,
      }
    })
    const { tabs, ...geometry } = bounds
    assert.deepEqual(geometry, {
      top: insets.top,
      bottom: height,
      fixedTop: insets.top,
      fixedBottom: height,
      left: insets.left,
      right: insets.right,
      nav: wide ? height : null,
      keyboard,
      overflow: 0,
      scroll: 0,
    })
    if (!wide && !keyboard) assert(tabs, 'The phone tabs should be visible while folded')
    const button = await action.boundingBox()
    assert(button && button.y >= insets.top)
    const gap = (tabs ?? height) - button.y - button.height
    if (tabs || keyboard)
      assert(gap >= 0 && gap < insets.bottom, 'Only the last row needs a safe inset')
    else assert(gap >= insets.bottom, 'Leave room for the system gesture area')
  }
  await check(landscape.height)
  // Fixed layers must remain inside the new viewport even before the resize
  // event replaces a previous height.
  await page.evaluate(() => document.documentElement.style.setProperty('--app-height', '1338px'))
  await check(landscape.height)
  await page.evaluate(() => document.documentElement.style.removeProperty('--app-height'))
  if (text) {
    const list = page.locator('[data-message-scroll]')
    assert(
      await list.evaluate(el => {
        el.scrollTop = 0
        el.scrollTop = el.scrollHeight
        return el.scrollTop > 0 && scrollY === 0
      }),
      'Long histories must scroll inside the message pane'
    )
  }
  await page.setViewportSize(folded)
  await check(folded.height)
  await page.setViewportSize(landscape)
  await check(landscape.height)
  // During an unfold the visual viewport can already have the new dimensions
  // while retaining the old scale. Multiplying the two made the entire app twice as tall.
  await page.evaluate(() => {
    const view = visualViewport!
    Object.defineProperty(view, 'scale', { configurable: true, value: 2 })
    view.dispatchEvent(new Event('resize'))
  })
  await check(landscape.height)
  await page.evaluate(() => {
    const view = visualViewport!
    Object.defineProperty(view, 'width', { configurable: true, value: innerWidth / 2 })
    Object.defineProperty(view, 'height', { configurable: true, value: innerHeight / 2 })
    view.dispatchEvent(new Event('resize'))
  })
  await check(landscape.height)
  if (text) {
    await action.focus()
    await page.evaluate(() => {
      const view = visualViewport!
      Object.defineProperty(view, 'height', { configurable: true, value: 200 })
      view.dispatchEvent(new Event('resize'))
    })
    await check(400, true)
    // Only a window resize arrives on some web views.
    await page.evaluate(() => {
      const view = visualViewport!
      for (const key of ['height', 'width', 'scale']) Reflect.deleteProperty(view, key)
      window.dispatchEvent(new Event('resize'))
    })
    await check(landscape.height)
  }
}

const name = process.env.BROWSER ?? 'chromium'
assert(name === 'chromium' || name === 'webkit' || name === 'firefox')
const browser = await { chromium, firefox, webkit }[name].launch({
  executablePath: process.env[name.toUpperCase() + '_PATH'],
})
try {
  for (const { width, height, zoom, sidebar, stage } of [
    { width: 320, height: 568, zoom: 2, sidebar: 176, stage: 311 },
    { width: 390, height: 844, zoom: 1, sidebar: 240, stage: 720 },
  ]) {
    const page = await browser.newPage({
      viewport: { width, height },
      hasTouch: true,
      isMobile: name !== 'firefox',
    })
    const errors: Error[] = []
    page.on('pageerror', error => errors.push(error))
    page.setDefaultTimeout(5000)
    page.setDefaultNavigationTimeout(30_000)
    await page.route('**/*', route => {
      const url = new URL(route.request().url())
      if (url.pathname === '/') {
        if (['?empty', '?joined', '?text', '?guest'].includes(url.search)) {
          return route.fulfill({
            contentType: 'text/html',
            body: `<!doctype html><html data-theme="black"><meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover"><style>${safeCss}</style><body><script type="module" src="/bundle.js"></script>`,
          })
        }
        const box =
          url.search === '?stage'
            ? `height:${stage}px`
            : url.search === '?settings' || url.search === '?audience'
              ? 'height:100dvh;overflow-y:auto'
              : `width:${sidebar}px`
        return route.fulfill({
          contentType: 'text/html',
          body: `<!doctype html><html data-theme="dark"><meta name="viewport" content="width=device-width"><style>${css}html{--app-zoom:${zoom}}main{display:flex;flex-direction:column;${box}}</style><body><script type="module" src="/bundle.js"></script>`,
        })
      }
      if (url.pathname === '/bundle.js')
        return route.fulfill({ contentType: 'application/javascript', body: js })
      if (url.pathname.endsWith('/events'))
        return route.fulfill({ json: { events: [], manageable: [1], next: null } })
      if (url.pathname.endsWith('/room'))
        return route.fulfill({
          json: {
            can_announce: true,
            can_manage: true,
            channel_id: 1,
            event_id: null,
            hands: [],
            invited: [],
            invited_by: null,
            live: false,
            muted: [],
            server: 'club',
            speakers: [],
            spotlight: [],
            topic: null,
          },
        })
      return route.abort()
    })
    await serveBrowserCrypto(page)
    if (width === 320) {
      await guestLayout(page)
      for (const mode of ['empty', 'joined', 'text']) await shellLayout(page, mode)
      console.log(
        browser.browserType().name(),
        'passed folded and unfolded text, voice, safe areas and keyboard'
      )
      await page.setViewportSize({ width, height })
    }
    if (process.argv.includes('--viewport')) {
      assert.deepEqual(errors, [])
      await page.close()
      break
    }
    for (const mode of ['full', 'large', 'stage', 'expanded', 'dm', 'settings', 'audience']) {
      await page.goto(`https://shown.test/?${mode}`)
      const button = (name: string) => page.getByRole('button', { name, exact: true })
      const exit = mode === 'dm' ? 'Leave call' : 'Leave voice'
      if (mode === 'stage' || mode === 'expanded' || mode === 'dm') {
        if (mode === 'dm') {
          const name = page.locator('[data-call-head]').getByText('Audit Caller', { exact: true })
          await name.waitFor()
          await page.getByTitle('Call length').waitFor()
        } else {
          await button('Schedule event').waitFor()
          await button('Room controls').waitFor()
        }
        await button('Focus Reader').waitFor()
        const leave = await button(exit).boundingBox()
        assert(leave && leave.y >= 0 && leave.y + leave.height <= height)
        for (const name of ['Mute', 'Turn on camera', 'Share screen', exit]) {
          const box = await button(name).boundingBox()
          assert(box && box.width >= 44 && box.height >= 44)
          if (name !== 'Mute' || zoom === 1)
            assert.equal(box.y, leave.y, `${name} should be on the same line as ${exit}`)
          await button(name).tap({ trial: true })
        }
        // The floating bar used to cover both room actions while the call was open.
        if (mode !== 'dm') {
          if (zoom === 1)
            assert.equal(
              (await button('Schedule event').boundingBox())?.y,
              (await button('Room controls').boundingBox())?.y
            )
          for (const name of ['Schedule event', 'Room controls'])
            await button(name).tap({ trial: true })
        }
      } else if (mode === 'audience') {
        await button('Raise hand').tap({ trial: true })
        const hand = await button('Raise hand').boundingBox()
        const leave = await button(exit).boundingBox()
        assert(hand && leave && hand.y === leave.y && hand.height === leave.height)
        const caption = page.getByRole('status', { name: 'Live captions' })
        const label = caption.getByText('Captions paused while deafened')
        const notice = await label.boundingBox()
        const line = await label.evaluate(el => parseFloat(getComputedStyle(el).lineHeight))
        const icon = await caption.locator('svg').boundingBox()
        assert(notice && icon)
        assert(Math.abs(notice.y + line / 2 - icon.y - icon.height / 2) < 1)
      } else if (mode === 'settings') {
        await page.getByText(/ConferenceRoomUSBMicrophone/).waitFor()
        const edges = []
        for (const label of [
          'Microphone input',
          'Speaker output',
          'Camera',
          'Allow camera access',
          'Camera view',
          'Show my camera to me',
          'Mirror my camera',
          'Streams',
          'Start watching streams automatically',
        ]) {
          const box = await page.getByText(label, { exact: true }).boundingBox()
          assert(box)
          edges.push(box.x)
        }
        assert(Math.max(...edges) - Math.min(...edges) < 1, 'Voice setting titles must align')
      } else {
        const row = page.locator('[data-voice-channel]')
        await row.waitFor()
        assert.equal(await row.getAttribute('aria-disabled'), mode === 'full' ? 'true' : null)
        const label = await row.locator('[data-tip-text]').boundingBox()
        assert(label && label.width > 0, 'The capacity badge displaced the channel name')
        const badge = row.getByTitle(mode === 'full' ? '1 of 1 connected' : '1 of 10000 connected')
        assert(await badge.evaluate(el => el.scrollWidth <= el.clientWidth))
        await page.getByRole('img', { name: 'Muted', exact: true }).waitFor()
      }
      const m = await measure(page)
      assert.deepEqual(layoutIssues(m.layout, m.frame).map(describeIssue), [])
      assert.deepEqual(auditIssues(m.audit, 0.5, zoom).map(describeAudit), [])
      if (mode === 'dm') {
        // The profile chip must leave the tile tappable, even above a participant strip.
        await button('Focus Reader').tap()
        await button('Back to grid from Reader').waitFor()
        const strip = page.locator('[data-tile="audit-owner"]')
        const thumb = await strip.boundingBox()
        const main = await page.locator('[data-tile="reader"]').boundingBox()
        assert(thumb && main)
        assert(
          Math.abs(thumb.x + thumb.width / 2 - main.x - main.width / 2) < 1,
          'A single thumbnail should be centered under the focused tile'
        )
        await strip.tap({ trial: true })
        await button('Back to grid from Reader').tap()
        await button('Focus Reader').waitFor()
        if (zoom === 2) {
          // A fixed eight-pixel allowance used to send the second tile to the next line.
          await page.setViewportSize({ width: 640, height: 840 })
          await page.waitForFunction(() => {
            const [left, right] = [...document.querySelectorAll('[data-tile]')].map(el =>
              el.getBoundingClientRect()
            )
            return left && right && left.top === right.top && right.left - left.right === 16
          })
          await page.setViewportSize({ width, height })
        }
      }
      if (mode === 'expanded' || mode === 'dm') {
        await button(exit).tap()
        await page.getByRole('dialog').waitFor({ state: 'detached' })
      }
    }
    assert.deepEqual(errors, [])
    await page.close()
  }
} finally {
  await browser.close()
}
