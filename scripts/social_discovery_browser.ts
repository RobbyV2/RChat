// bun scripts/social_discovery_browser.ts. Uses the production CSS and real
// controls against an isolated in-memory page with no external traffic. BROWSER=webkit uses WebKit.
import assert from 'node:assert/strict'
import { fileURLToPath } from 'node:url'
import { join } from 'node:path'
import postcss from 'postcss'
import tailwind from '@tailwindcss/postcss'
import { chromium, devices, webkit, type Locator, type Page } from 'playwright-core'
import { describeIssue, layoutIssues } from '../apps/web/app/lib/layout_check'
import { measure } from './layout_audit_measure'
import { pullSheetDown } from './browser_sheet'

const local = (path: string) => fileURLToPath(new URL('../' + path, import.meta.url))
const bundle = await Bun.build({
  entrypoints: [local('apps/web/app/lib/__tests__/browser/social_discovery.tsx')],
  target: 'browser',
  external: ['/fonts/*'],
  define: { 'process.env.NODE_ENV': '"production"', 'process.env': '{}' },
})
if (!bundle.success) throw new AggregateError(bundle.logs, 'Social discovery fixture')
const js = await bundle.outputs.find(item => item.path.endsWith('.js'))!.text()
const styles = local('apps/web/app/globals.css')
const { css } = await postcss([tailwind({ base: local('apps/web') })]).process(
  await Bun.file(styles).text(),
  { from: styles }
)
const browser =
  process.env.BROWSER === 'webkit'
    ? await webkit.launch({ executablePath: process.env.WEBKIT_PATH })
    : await chromium.launch({ executablePath: process.env.CHROMIUM_PATH })
const snapshots = process.env.RCHAT_DISCOVERY_SHOTS
const settle = async (page: Page) =>
  page.evaluate(
    () =>
      new Promise<void>(resolve =>
        requestAnimationFrame(() => requestAnimationFrame(() => resolve()))
      )
  )
async function panel(page: Page, box: Locator, name: string) {
  await box.waitFor()
  await settle(page)
  const bounds = await box.evaluate(el => {
    const r = el.getBoundingClientRect()
    return {
      left: r.left,
      right: r.right,
      top: r.top,
      bottom: r.bottom,
      height: r.height,
      width: r.width,
      scroll: el.scrollWidth - el.clientWidth,
    }
  })
  const { width, height } = page.viewportSize()!
  if (snapshots)
    await page.screenshot({ path: join(snapshots, name + '.png'), animations: 'disabled' })
  const detail = name + ' ' + JSON.stringify(bounds)
  console.log(detail)
  const measured = await measure(page)
  const issues = layoutIssues(measured.layout, measured.frame).map(describeIssue)
  assert.deepEqual(issues, [], name)
  assert(
    bounds.left >= -1 &&
      bounds.top >= -1 &&
      bounds.right <= width + 1 &&
      bounds.bottom <= height + 1,
    detail
  )
  assert(
    bounds.width >= Math.min(260, width - 40) && bounds.height >= 110 && bounds.scroll <= 1,
    detail
  )
}

async function profileAlignment(dialog: Locator, frame: string) {
  const positions = await dialog.evaluate(el => {
    const rect = (selector: string) => el.querySelector(selector)!.getBoundingClientRect()
    const name = rect('[data-profile-identity] :is(h2, h3)')
    const contact = rect('[aria-label="Contact"]')
    const membership = rect('[aria-label="Membership"]')
    const copy = rect('[aria-label="Copy User ID"]')
    const close = rect('[aria-label="Close"]')
    const full = !!el.querySelector('[data-profile-identity="full"]')
    return {
      contact: contact.left - name.left,
      membership: membership.left - name.left,
      pictureOverlap: rect('[aria-label="View profile picture"]').bottom - copy.top,
      ...(full
        ? {
            tabs: rect('[role="tablist"]').left - name.left,
            copy: copy.left + copy.width / 2 - (close.left + close.width / 2),
          }
        : {
            actions: rect('[aria-label="Profile actions"]').left - name.left,
            copy: copy.top + copy.height / 2 - (close.top + close.height / 2),
          }),
    }
  })
  const { pictureOverlap, ...offsets } = positions
  assert(pictureOverlap > 0, frame + ' profile controls fit beside the picture')
  for (const [part, offset] of Object.entries(offsets))
    assert(Math.abs(offset) <= 1, `${frame} ${part} off by ${offset}px`)
}

async function profileMedia(page: Page, surface: 'compact' | 'full' | 'guest', touch: boolean) {
  const identity =
    surface === 'guest'
      ? page.getByRole('tabpanel', { name: 'Profile' })
      : page.locator(`[data-profile-identity="${surface}"]`)
  for (const [what, w, h] of [
    ['picture', 1024, 1024],
    ['banner', 1600, 384],
  ] as const) {
    const trigger = identity.getByRole('button', { name: 'View profile ' + what })
    await trigger.waitFor()
    if (touch && what === 'banner') {
      // Keep clear of both the grip and the overlapping profile picture.
      const x = await trigger.evaluate(el => el.clientWidth - 24)
      await trigger.tap({ position: { x, y: 24 } })
    } else if (touch) await trigger.tap()
    else if (surface === 'full') await trigger.press('Enter')
    else await trigger.click()
    const viewer = page.getByRole('dialog', { name: 'Image viewer' })
    const image = viewer.locator('[data-lightbox-image] img')
    const size = await image.evaluate(async (img: HTMLImageElement) => {
      await img.decode()
      return [img.naturalWidth, img.naturalHeight]
    })
    assert.deepEqual(size, [w, h], `${surface} ${what} opens at full resolution`)
    await page.keyboard.press('Tab')
    assert(await viewer.evaluate(el => el.contains(document.activeElement)), 'Viewer keeps focus')
    const save = viewer.getByRole('button', { name: 'Save', exact: true })
    const [download] = await Promise.all([
      page.waitForEvent('download'),
      touch ? save.tap() : save.click(),
    ])
    assert.equal(download.suggestedFilename(), `profile-${what}.png`)
    const file = Buffer.from(await Bun.file(await download.path()).arrayBuffer())
    assert.equal(file.toString('ascii', 1, 4), 'PNG')
    assert.deepEqual([file.readUInt32BE(16), file.readUInt32BE(20)], [w, h])
    await download.delete()
    if (touch) await viewer.getByRole('button', { name: 'Close', exact: true }).tap()
    else await page.keyboard.press('Escape')
    await viewer.waitFor({ state: 'detached' })
    await settle(page)
    assert(await trigger.evaluate(el => document.activeElement === el), 'Profile regains focus')
  }
}

async function profileRoles(page: Page, frame: string, touch: boolean) {
  const activate = (button: Locator) => (touch ? button.tap() : button.press('Enter'))
  const dialog = page.getByRole('dialog')
  const actions = dialog.getByRole('group', { name: 'Profile actions' })
  const tabs = dialog.getByRole('tab')
  await page.goto('https://garden.test/?member', { timeout: 20000 })
  await activate(page.getByRole('button', { name: 'Mira Torres' }))
  await dialog.getByText(/Joined pacific-coast/).waitFor()
  await panel(page, dialog, 'member-' + frame)
  const dates = await dialog
    .locator('dl dd')
    .evaluateAll(items =>
      items.map(
        item =>
          item.parentElement!.getBoundingClientRect().right - item.getBoundingClientRect().right
      )
    )
  assert.equal(dates.length, 2)
  assert(
    dates.every(offset => Math.abs(offset) <= 1),
    frame + ' membership dates align'
  )

  await page.goto('https://garden.test/?owner', { timeout: 20000 })
  await activate(page.getByRole('button', { name: 'Mira Torres' }))
  const compose = actions.getByRole('button', { name: 'New post' })
  await compose.waitFor()
  await panel(page, dialog, 'owner-' + frame)
  assert.deepEqual(await actions.getByRole('button').allTextContents(), [
    'View full profile',
    'Posts',
    'New post',
    'Edit profile',
  ])
  assert.equal(await dialog.getByRole('group', { name: 'Contact' }).count(), 0)
  await activate(compose)
  await dialog.getByRole('textbox', { name: 'New post' }).waitFor()
  assert.deepEqual(await tabs.allTextContents(), ['Profile', 'Posts', 'Following'])
  await dialog.getByRole('tab', { name: 'Posts', selected: true }).waitFor()
  await activate(dialog.getByRole('tab', { name: 'Profile' }))
  const edit = actions.getByRole('button', { name: 'Edit profile' })
  await edit.waitFor()
  assert.deepEqual(await actions.getByRole('button').allTextContents(), ['Edit profile'])
  await activate(edit)
  await dialog.locator('#row-user_profile').waitFor()

  await page.goto('https://garden.test/?guest', { timeout: 20000 })
  await dialog.getByRole('heading', { name: 'Mira Torres' }).waitFor()
  await panel(page, dialog, 'guest-' + frame)
  assert.deepEqual(await tabs.allTextContents(), ['Profile', 'Posts'])
  assert.equal(await actions.count(), 0)
  await profileMedia(page, 'guest', touch)
  await activate(dialog.getByRole('tab', { name: 'Posts' }))
  await dialog.getByText('Public posts only').waitFor()
  await dialog.getByText('No public posts to show.').waitFor()
  assert.equal(await dialog.getByRole('button', { name: /^(New post|Follow)$/ }).count(), 0)

  // A cold public link has no guest session or enclosing dialog to host the viewer.
  if (frame === '390') {
    await page.goto('https://garden.test/?public', { timeout: 20000 })
    const login = page.getByRole('link', { name: 'Sign in to RChat' })
    assert.match((await login.getAttribute('href')) ?? '', /%2Fusers%2Fmira%2F/)
    await page.getByRole('heading', { name: 'Mira Torres' }).waitFor()
    await profileMedia(page, 'guest', touch)
  }
}

async function federatedDrafts(page: Page) {
  await page.goto('https://garden.test/?activitypub', { timeout: 20000 })
  const button = (name: string) => page.getByRole('button', { name, exact: true })
  const report = page.getByRole('textbox', { name: 'Reason for reporting' })
  const reply = page.getByRole('textbox', { name: 'Public reply' })
  await button('Report post').click()
  await report.fill('Private note')
  await button('Like').click()
  await button('Undo like').waitFor()
  assert.equal(await report.inputValue(), 'Private note')
  await button('Send report').click()
  await report.waitFor({ state: 'detached' })

  await button('Boost').click()
  await button('Boost publicly').click()
  await button('Undo boost').waitFor()
  await button('Reply').click()
  assert.equal(await reply.inputValue(), '')
  await reply.fill('Public response')
  await button('Undo like').click()
  await button('Like').waitFor()
  assert.equal(await reply.inputValue(), 'Public response')
  await button('Undo boost').click()
  await button('Boost').waitFor()
  assert.equal(await reply.inputValue(), 'Public response')
  await button('Reply publicly').click()
  await reply.waitFor({ state: 'detached' })
  await button('Reply').click()
  assert.equal(await reply.inputValue(), '')
}

async function navigation(page: Page) {
  await page.goto('https://garden.test/?navigation', { timeout: 20000 })
  const nav = page.getByRole('navigation', { name: 'Phone navigation' })
  const tabs = nav.getByRole('tab')
  await nav.getByRole('button', { name: 'Call', exact: true }).waitFor()
  for (const name of ['Home', 'Letters', 'Feed', '3 notifications Inbox', 'You'])
    await nav.getByRole('tab', { name, exact: true }).waitFor()
  assert.equal(await tabs.count(), 5)
  const bell = page.getByRole('button', { name: 'Inbox, 3 notifications' })
  const badge = bell.locator('[data-ping-badge]')
  await bell.waitFor()
  await nav.locator('[data-ping-badge="3"]').waitFor()
  assert(!(await badge.isVisible()))
  const editor = page.getByRole('textbox', { name: 'Message' })
  await editor.focus()
  await badge.waitFor()
  assert(!(await nav.isVisible()))
  await editor.blur()
  await nav.waitFor()
  assert(!(await badge.isVisible()))
  for (const width of [320, 344, 360, 390, 768, 1280]) {
    await page.setViewportSize({ width, height: 568 })
    for (const rem of [16, 32]) {
      await page.evaluate(rem => {
        document.documentElement.style.fontSize = rem + 'px'
      }, rem)
      await settle(page)
      const geometry = await nav.evaluate(el => {
        const list = el.querySelector('[role="tablist"]')!
        const items = [...el.querySelectorAll('button')].map(button => {
          const { x, y, width, height } = button.getBoundingClientRect()
          return { x, y, width, height }
        })
        return {
          items,
          overflow: Math.max(el.scrollWidth - el.clientWidth, list.scrollWidth - list.clientWidth),
        }
      })
      const detail = JSON.stringify({ width, rem, ...geometry })
      console.log('Phone navigation', detail)
      assert.equal(geometry.items.length, 6, detail)
      assert(geometry.overflow <= 1, detail)
      const [first, ...others] = geometry.items
      const center = first.y + first.height / 2
      assert(
        others.every(button => Math.abs(button.y + button.height / 2 - center) < 1),
        detail
      )
      for (const item of geometry.items)
        assert(
          item.width >= 44 && item.height >= 44 && item.x >= 0 && item.x + item.width <= width + 1,
          detail
        )
      const { layout, frame } = await measure(page)
      assert.deepEqual(layoutIssues(layout, frame).map(describeIssue), [], detail)
    }
  }
  await page.goto('https://garden.test/?rail', { timeout: 20000 })
  const rail = page.locator('[data-server-rail]')
  const list = rail.locator('[data-rail-scroll]')
  const profile = page.getByRole('button', { name: 'Your profile' })
  await profile.waitFor()
  // Populate the real rail with enough unread tiles to exercise both directions.
  await list.evaluate(el => {
    const first = el.querySelector<HTMLElement>('[data-home-button]')!
    first.dataset.unreadTarget = 'message'
    for (let i = 0; i < 30; ++i) {
      const tile = first.cloneNode(true) as HTMLElement
      tile.removeAttribute('data-home-button')
      first.parentElement!.append(tile)
    }
  })
  for (const [width, height, rem] of [
    [320, 568, 8],
    [390, 700, 16],
    [952, 669, 32],
  ]) {
    await page.setViewportSize({ width, height })
    await page.evaluate(rem => {
      document.documentElement.style.fontSize = rem + 'px'
    }, rem)
    await settle(page)
    // The first and last tile need room for their outside keyboard focus rings.
    const edges = await list.evaluate(el => {
      const home = el.querySelector<HTMLElement>('[data-home-button]')!
      const frame = el.getBoundingClientRect()
      el.scrollTop = 0
      const first = home.getBoundingClientRect().top - frame.top
      el.scrollTop = el.scrollHeight
      const last =
        frame.bottom - home.parentElement!.lastElementChild!.getBoundingClientRect().bottom
      return [first, last]
    })
    assert(
      edges.every(gap => Math.abs(gap - rem / 2) <= 1),
      JSON.stringify({ rem, edges })
    )
    await list.evaluate(el => {
      el.scrollTop = el.scrollHeight / 2
    })
    await rail.locator('[data-unread-edge=top]').waitFor()
    await rail.locator('[data-unread-edge=bottom]').waitFor()
    const layout = await rail.evaluate(el => {
      const box = (s: string) => el.querySelector(s)!.getBoundingClientRect()
      const list = box('[data-rail-scroll]')
      const switcher = box('[data-switcher-tile]')
      const you = document.querySelector('main')!
      return {
        profileOverflow: you.scrollWidth - you.clientWidth,
        profileHeight: you.querySelector('[aria-label="Your profile"]')!.getBoundingClientRect()
          .height,
        railOverflow: el.scrollWidth - el.clientWidth,
        centered: Math.abs(switcher.left + switcher.width / 2 - (list.left + list.width / 2)),
        above: list.top - box('[data-unread-edge=top]').bottom,
        below: box('[data-unread-edge=bottom]').top - list.bottom,
      }
    })
    const detail = JSON.stringify({ width, height, rem, ...layout })
    assert(
      layout.profileHeight >= 44 &&
        layout.profileOverflow <= 1 &&
        layout.railOverflow <= 1 &&
        layout.centered <= 0.5,
      detail
    )
    assert(layout.above >= 0 && layout.below >= 0, detail)
    const before = await list.evaluate(el => el.scrollTop)
    await rail.locator('[data-unread-edge=bottom]').tap()
    assert((await list.evaluate(el => el.scrollTop)) > before, detail)
  }
  // At high zoom in landscape, leave the space for scrolling when arrows cannot fit.
  await page.setViewportSize({ width: 952, height: 330 })
  await rail.locator('[data-unread-edge]').first().waitFor({ state: 'detached' })
  assert(await list.evaluate(el => el.clientHeight >= 44 && el.scrollHeight > el.clientHeight))
}
try {
  for (const [width, height, scale] of [
    [1280, 816, 1],
    [390, 844, 1],
    [320, 640, 1],
    [320, 568, 2],
    [412, 839, 1],
    [768, 800, 2],
  ] as const) {
    const page = await browser.newPage({
      ...(width === 320 ? devices['iPhone SE'] : width === 412 ? devices['Pixel 8'] : {}),
      viewport: { width, height },
      hasTouch: width < 500,
      reducedMotion: 'reduce',
    })
    try {
      page.setDefaultTimeout(4000)
      const errors: string[] = []
      const frame = scale === 1 ? String(width) : `${width}-${scale}x`
      page.on('pageerror', e => {
        errors.push(e.message)
        console.error(e.message, e.stack?.slice(0, 490))
      })
      await page.route('**/*', async route => {
        const url = new URL(route.request().url())
        if (url.origin !== 'https://garden.test') return route.abort()
        // WebKit also routes local object URLs for the preview and saved PNG.
        if (url.protocol === 'blob:') return route.continue()
        if (url.pathname === '/rchat_logo.png')
          return route.fulfill({
            path: local('apps/web/public/rchat_logo.png'),
            contentType: 'image/png',
          })
        if (url.pathname === '/bundle.js')
          return route.fulfill({ body: js, contentType: 'application/javascript' })
        if (/^\/wasm\/rchat_wasm(?:_bg\.wasm|(?:_js)?\.js)$/.test(url.pathname))
          return route.fulfill({
            path: local('apps/web/public' + url.pathname),
            contentType: url.pathname.endsWith('.wasm')
              ? 'application/wasm'
              : 'application/javascript',
          })
        if (url.pathname !== '/')
          return route.fulfill({ status: 404, json: { error: 'Unavailable' } })
        return route.fulfill({
          contentType: 'text/html',
          body:
            '<!doctype html><html lang="en" data-theme="' +
            (width === 390 ? 'light' : 'dark') +
            '"><meta name="viewport" content="width=device-width"><style>' +
            css +
            '\nhtml{font-size:' +
            scale * 100 +
            '%}body>main{padding:12vh 5vw}</style><body><script type="module" src="/bundle.js"></script></body></html>',
        })
      })
      await page.goto('https://garden.test/', { timeout: 20000 })
      const opener = page.getByRole('button', { name: 'Mira Torres' })
      await opener.focus()
      await opener.press('Enter')
      const dialog = page.getByRole('dialog')
      await page.getByRole('button', { name: 'View full profile' }).waitFor()
      await page.getByText('Add friend', { exact: true }).waitFor()
      await panel(page, dialog, 'popover-' + frame)
      await profileAlignment(dialog, 'popover-' + frame)
      if (width === 390) {
        const banner = dialog.getByRole('button', { name: 'View profile banner' })
        await pullSheetDown(banner)
        assert(await dialog.isVisible(), 'The banner keeps its own gestures')
        const grip = dialog.locator('[data-sheet-grip]')
        const heading = dialog.locator('[data-profile-identity] h2')
        for (const start of [grip, heading]) {
          await pullSheetDown(start, start === grip)
          await dialog.waitFor({ state: 'detached' })
          await settle(page)
          assert(await opener.evaluate(el => document.activeElement === el), 'Profile focus return')
          await opener.press('Enter')
        }
      }
      if (width === 1280 || width === 390) await profileMedia(page, 'compact', width === 390)
      await page.getByRole('button', { name: 'View full profile' }).click()
      await page.getByRole('heading', { name: 'Profile', exact: true }).waitFor()
      await page.getByText('Add friend', { exact: true }).waitFor()
      await panel(page, dialog, 'profile-' + frame)
      await profileAlignment(dialog, 'profile-' + frame)
      if (width === 1280 || width === 390) await profileMedia(page, 'full', width === 390)
      await page.keyboard.press('Escape')
      await dialog.waitFor({ state: 'hidden' })
      await settle(page)
      assert(await opener.evaluate(el => document.activeElement === el), 'Profile focus return')
      await page.getByRole('button', { name: 'Commands' }).click()
      const combo = page.getByRole('combobox', { name: 'Search or run a command' })
      await combo.fill('mail')
      await page
        .getByRole('option', { name: /Open Letters/i })
        .first()
        .waitFor()
      await panel(page, dialog, 'palette-' + frame)
      await combo.press('ArrowDown')
      await settle(page)
      assert(
        await combo.evaluate(
          el =>
            document.activeElement === el &&
            !!document.getElementById(el.getAttribute('aria-activedescendant') ?? '')
        ),
        'Palette keyboard selection'
      )
      await combo.fill('compose')
      await page
        .getByRole('option', { name: /New letter/i })
        .first()
        .click()
      await page.locator('body[data-destination="compose"]').waitFor()
      await dialog.waitFor({ state: 'hidden' })
      for (const [query, title, expected] of [
        ['timeline', /Following feed/i, 'following'],
        ['my posts', /My posts/i, 'mine'],
        ['mailbox', /Open Letters/i, 'letters'],
      ] as const) {
        await page.getByRole('button', { name: 'Commands' }).click()
        await combo.fill(query)
        await page.getByRole('option', { name: title }).first().click()
        await page.locator('body[data-destination="' + expected + '"]').waitFor()
        await dialog.waitFor({ state: 'hidden' })
      }
      await page.getByRole('button', { name: 'Commands' }).click()
      await combo.focus()
      await page.keyboard.press('Escape')
      await dialog.waitFor({ state: 'hidden' })
      await page.getByRole('button', { name: 'Settings', exact: true }).click()
      await panel(page, dialog, 'settings-' + frame)
      if (width < 500) {
        await page.getByRole('button', { name: 'Search settings' }).click()
        const search = page.getByRole('combobox', { name: 'Search settings' })
        await search.fill('light theme')
        await page.getByRole('option', { selected: true }).waitFor()
        await panel(page, dialog, 'settings-search-' + frame)
        if (width === 390) await search.press('Enter')
        else await page.getByRole('option', { selected: true }).tap()
        await page.waitForFunction(() => document.activeElement?.id === 'row-user_theme')
        await panel(page, dialog, 'settings-general-' + frame)
      }
      await page.keyboard.press('Escape')
      await dialog.waitFor({ state: 'hidden' })
      if (width === 1280 || width === 390 || (width === 320 && scale === 2))
        await profileRoles(page, frame, width < 500)
      if (width === 1280 || width === 390) await federatedDrafts(page)
      if (width === 320 && scale === 2) await navigation(page)
      assert.deepEqual(errors, [])
    } finally {
      await page.close()
    }
  }
} finally {
  await browser.close()
}
