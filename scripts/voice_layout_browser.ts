// Run with bun scripts/voice_layout_browser.ts and Playwright Chromium installed.
import assert from 'node:assert/strict'
import { fileURLToPath } from 'node:url'
import postcss from 'postcss'
import tailwind from '@tailwindcss/postcss'
import { chromium } from 'playwright-core'
import { auditIssues, describeAudit } from '../apps/web/app/lib/layout_audit'
import { describeIssue, layoutIssues } from '../apps/web/app/lib/layout_check'
import { serveBrowserCrypto } from './browser_crypto'
import { browserFixture } from './browser_fixture'
import { measure } from './layout_audit_measure'

const js = await browserFixture('voice_layout')
const base = fileURLToPath(new URL('../apps/web', import.meta.url))
const from = base + '/app/globals.css'
const { css } = await postcss([tailwind({ base })]).process(await Bun.file(from).text(), { from })
const browser = await chromium.launch()
try {
  for (const { width, height, zoom, sidebar, stage } of [
    { width: 320, height: 568, zoom: 2, sidebar: 176, stage: 311 },
    { width: 390, height: 844, zoom: 1, sidebar: 240, stage: 720 },
  ]) {
    const page = await browser.newPage({
      viewport: { width, height },
      hasTouch: true,
      isMobile: true,
    })
    const errors: Error[] = []
    page.on('pageerror', error => errors.push(error))
    page.setDefaultTimeout(5000)
    await page.route('**/*', route => {
      const url = new URL(route.request().url())
      if (url.pathname === '/') {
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
