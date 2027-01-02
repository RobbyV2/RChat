// Run with bun scripts/settings_dialog_browser.ts and Playwright Chromium installed.
import assert from 'node:assert/strict'
import { fileURLToPath } from 'node:url'
import postcss from 'postcss'
import tailwind from '@tailwindcss/postcss'
import { chromium, type Browser, type Page } from 'playwright-core'
import { apiTail } from '../apps/web/app/lib/api_version'
import { ANIM_DEFAULT } from '../apps/web/app/lib/motion/setting'
import type { ServerPasswords } from '../apps/web/app/lib/api/gen'
import { measure } from './layout_audit_measure'
import { layoutIssues, describeIssue } from '../apps/web/app/lib/layout_check'
import { auditIssues, describeAudit } from '../apps/web/app/lib/layout_audit'
import { schemeFor } from '../apps/web/app/lib/theme/scheme'

const local = (path: string) => fileURLToPath(new URL('../' + path, import.meta.url))
const bundle = await Bun.build({
  entrypoints: [local('apps/web/app/lib/__tests__/browser/settings_dialogs.tsx')],
  target: 'browser',
  external: ['/fonts/*'],
  define: { 'process.env.NODE_ENV': '"production"', 'process.env': '{}' },
})
if (!bundle.success) throw new AggregateError(bundle.logs, 'Cannot build settings fixture')
const js = await bundle.outputs.find(item => item.path.endsWith('.js'))!.text()
const own = await Promise.all(
  bundle.outputs.filter(item => item.path.endsWith('.css')).map(item => item.text())
)
const stylePath = local('apps/web/app/globals.css')
const { css } = await postcss([tailwind({ base: local('apps/web') })]).process(
  await Bun.file(stylePath).text(),
  { from: stylePath }
)

type Scheme = 'dark' | 'light'
const PHONE = { width: 390, height: 844 }
const DESKTOP = { width: 1280, height: 800 }

const open = async (
  browser: Browser,
  hash: string,
  {
    viewport = DESKTOP,
    scheme = 'dark' as Scheme,
    anim = false,
    device = false,
    desktop = false,
  } = {}
) => {
  const page = await browser.newPage({
    viewport,
    colorScheme: scheme,
    hasTouch: viewport.width < 500,
    reducedMotion: device ? 'reduce' : 'no-preference',
  })
  const errors: Error[] = []
  page.on('pageerror', error => errors.push(error))
  page.setDefaultTimeout(5000)
  page.setDefaultNavigationTimeout(30000)
  if (device) await page.clock.install()
  if (desktop)
    await page.addInitScript(() => {
      // Hold the native response until after the jump, including when the user leaves.
      const ready = new Promise<void>(resolve =>
        window.addEventListener('preferences-ready', () => resolve(), { once: true })
      )
      const status = { token: 1, revision: 1, channel: 'stable', checkedAt: null, error: null }
      let settings = {
        v: 1,
        mode: 'direct',
        chain: [],
        rules: [],
        paused: false,
        pac: null,
        previewsThroughProxy: false,
      }
      const networkState = () => ({
        settings,
        enabled: settings.paused || settings.mode !== 'direct',
        held: settings.paused ? 'paused' : null,
        systemOnly: false,
      })
      Object.assign(window, {
        __RCHAT_DESKTOP__: { os: 'linux', version: '0.4.0' },
        __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener() {} },
        __TAURI_INTERNALS__: {
          transformCallback: () => 1,
          async invoke(
            command: string,
            args: { action?: string; settings?: typeof settings; paused?: boolean } = {}
          ) {
            switch (command) {
              case 'network_state':
                return networkState()
              case 'network_save':
                if (!args.settings || JSON.stringify(args.settings).includes('example credential'))
                  throw new Error('Invalid proxy settings')
                settings = args.settings
                return networkState()
              case 'network_pause':
                settings = { ...settings, paused: !!args.paused }
                return networkState()
              case 'desktop_settings':
                await ready
                return {
                  minimize_to_tray: false,
                  mute_notifications: false,
                  auto_update: false,
                  channel: 'stable',
                  boot: { on: false, client: true, hidden: false, server: false },
                  server: { set_up: false },
                }
              case 'autostart':
              case 'appimage_menu':
                return false
              case 'installation':
                return 'appimage'
              case 'tray_preferences':
                return { available: true, muted: false }
              case 'update_status':
                return { ...status, phase: 'idle' }
              case 'update_action':
                if (args.action !== 'check') throw new Error('Unexpected update action')
                return { ...status, revision: 2, phase: 'current' }
              case 'capture_programs':
                return { selected: ['OBS'], families: [{ name: 'OBS', aliases: ['obs64'] }] }
              case 'plugin:event|listen':
              case 'plugin:event|unlisten':
                return 1
              default:
                throw new Error('Unexpected native command ' + command)
            }
          },
        },
      })
    })
  const push = hash.startsWith('push/')
  let configRequests = 0
  if (push)
    await page.addInitScript(() => {
      Object.defineProperty(Notification, 'permission', { value: 'default' })
    })
  await page.route('**/*', async route => {
    const url = new URL(route.request().url())
    if (hash === 'settings/network' && apiTail(url.pathname) === '/network/self') {
      configRequests++
      return route.fulfill({
        json: {
          client_address: '2001:db8:aaaa:bbbb:cccc:dddd:eeee:ffff',
          family: 'ipv6',
          via: 'trusted_proxy',
          host: 'settings.test',
          scheme: 'https',
        },
      })
    }
    if (hash === 'tour/phrase' && apiTail(url.pathname) === '/me/recovery')
      return route.fulfill({ json: { set: true, set_at: 1710000000, fresh_session: false } })
    if (push && apiTail(url.pathname) === '/push/config') {
      configRequests++
      return route.fulfill({
        json: { enabled: true, mobile: null, previews_allowed: true, public_key: 'test' },
      })
    }
    if (url.pathname === '/bundle.js')
      return route.fulfill({ contentType: 'application/javascript; charset=utf-8', body: js })
    if (/^\/wasm\/rchat_wasm(?:_bg\.wasm|(?:_js)?\.js)$/.test(url.pathname)) {
      return route.fulfill({
        path: local('apps/web/public' + url.pathname),
        contentType: url.pathname.endsWith('.wasm') ? 'application/wasm' : 'application/javascript',
      })
    }
    if (url.pathname !== '/') return route.fulfill({ status: 404, json: { error: 'Not found' } })
    await route.fulfill({
      contentType: 'text/html',
      body: `<html data-theme="${scheme}"><meta name="viewport" content="width=device-width"><style>${css}\n${own.join('\n')}</style><body><script type="module" src="/bundle.js"></script></body></html>`,
    })
  })
  await page.goto(`https://settings.test/${device ? '?device' : anim ? '?anim' : ''}#${hash}`)
  try {
    await page.locator('main > *').first().waitFor({ state: 'attached' })
  } catch (failure) {
    if (errors.length)
      throw new AggregateError(errors, `Could not open ${hash}`, { cause: failure })
    throw failure
  }
  if (anim)
    await page.locator(`:root[data-motion="${ANIM_DEFAULT.style}"]`).waitFor({ state: 'attached' })
  return { page, errors, configRequests: () => configRequests }
}

const openPeerSettings = (page: Page) =>
  page.evaluate(() => (window as never as { fixture: { openP2p: () => void } }).fixture.openP2p())

const dialogs = (page: Page) => page.locator('[role="dialog"]').count()

// Elements that stick out past the sides of the screen.
const sticksOut = (page: Page) =>
  page.evaluate(() =>
    [...document.querySelectorAll('[role="dialog"] *')]
      .filter(e => (e as HTMLElement).offsetParent !== null)
      .filter(e => {
        const r = e.getBoundingClientRect()
        // A clipped screen-reader hint has a 1px box and a negative margin.
        if (r.width <= 1 && r.height <= 1 && e.classList.contains('sr-only')) return false
        return r.right > innerWidth + 0.5 || r.left < -0.5
      })
      .map(e => e.outerHTML.slice(0, 80))
  )

const flashes = (page: Page, row: string) =>
  page.waitForFunction(id => document.getElementById(id)?.hasAttribute('data-flash'), row)

// The card and help span the heading's width. Measure whole color groups for vertical spacing
// because the text after a picker can wrap below it on a phone.
async function checkAppearance(page: Page) {
  const layout = await page.getByRole('heading', { name: 'Appearance' }).evaluate(heading => {
    const section = heading.closest('section')!
    const box = (selector: string) => section.querySelector(selector)!.getBoundingClientRect()
    const title = heading.getBoundingClientRect()
    const theme = box('#row-user_theme [role="radiogroup"]')
    const card = box('#row-user_theme_library .edge-outline-variant')
    const groups = [...section.querySelectorAll('#row-user_theme_colors [role="group"]')]
    const [accent, outline] = groups.map(group => group.getBoundingClientRect())
    const help = box('#row-user_theme_colors p')
    return {
      inset: title.left - box('#row-user_theme').left,
      edges: [title, theme, card, accent, outline, help].map(r => [r.left, r.right]),
      gaps: [
        card.top - theme.bottom,
        accent.top - card.bottom,
        outline.top - accent.bottom,
        help.top - outline.bottom,
      ],
      touch: matchMedia('(pointer: coarse)').matches,
      fields: groups.map(group => {
        const [picker, hex] = [...group.querySelectorAll('input')].map(e =>
          e.getBoundingClientRect()
        )
        return { left: picker.left, width: picker.width, height: picker.height, hex: hex.height }
      }),
    }
  })
  const { inset, edges, gaps, fields, touch } = layout
  assert(inset > 0)
  for (const edge of edges.slice(1)) assert.deepEqual(edge, edges[0])
  assert(
    gaps.every(gap => gap >= inset && Math.abs(gap - gaps[0]) < 0.5),
    JSON.stringify(gaps)
  )
  assert.equal(fields.length, 2)
  for (const field of fields) {
    assert.equal(field.left, edges[0][0])
    assert.equal(field.height, field.hex)
    if (touch) assert(Math.min(field.width, field.height) >= 44)
  }
}

const browser = await chromium.launch()
try {
  for (const viewport of [DESKTOP, { width: 320, height: 568 }]) {
    const { page, errors } = await open(browser, 'groups', { viewport })
    await page.getByRole('heading', { name: 'Joined automatically' }).waitFor()
    const { audit } = await measure(page)
    const headings = audit.filter(node => node.heading)
    assert(headings.length >= 5)
    assert.deepEqual(auditIssues(headings).map(describeAudit), [])
    assert.deepEqual(await sticksOut(page), [])
    assert.deepEqual(errors, [])
    await page.close()
  }
  for (const viewport of [DESKTOP, PHONE]) {
    for (const scheme of ['dark', 'light'] as const) {
      const { page, errors } = await open(browser, 'settings/network', {
        viewport,
        scheme,
        desktop: true,
      })
      const button = (name: string) => page.getByRole('button', { name, exact: true })
      const mode = page.getByRole('combobox', { name: 'Mode', exact: true })
      await mode.waitFor()
      assert.equal(await page.locator('#row-user_web_proxy').count(), 0)
      await button('Hold all traffic now').click()
      await button('Resume').click()
      await button('Hold all traffic now').waitFor()
      await mode.selectOption('chain')
      const first = page.getByRole('group', { name: 'First proxy' })
      await first.getByLabel('Host', { exact: true }).fill('proxy.test')
      await first.getByLabel('User name (optional)').fill('fixture')
      const secret = first.getByLabel('Password')
      await secret.fill('example credential')
      const dns = first.getByRole('switch')
      await dns.click()
      assert.equal(await dns.evaluate(el => el.matches(':focus-visible')), false)
      await page.getByText(/Name lookups leave this device directly/).waitFor()
      await page.keyboard.press('Tab')
      assert.equal(
        await button('Add a second proxy').evaluate(el => el.matches(':focus-visible')),
        true
      )
      await page.keyboard.press('Enter')
      const second = page.getByRole('group', { name: 'Second proxy' })
      await second.getByLabel('Host', { exact: true }).fill('second.test')
      assert.deepEqual(await second.locator('select option').allTextContents(), [
        'HTTP CONNECT',
        'HTTPS',
      ])
      assert.deepEqual(await sticksOut(page), [])
      const add = button('Add an exception')
      await add.click()
      const sheet = page.getByRole('dialog', { name: 'Add an exception' })
      await sheet.getByLabel(/Host or domain/).fill('.internal.test')
      await page.keyboard.press('Escape')
      await sheet.waitFor({ state: 'hidden' })
      assert.equal(await add.evaluate(el => document.activeElement === el), true)
      await page.keyboard.press('Enter')
      await sheet.getByLabel(/Host or domain/).fill('.internal.test')
      assert.deepEqual(await sticksOut(page), [])
      await sheet.getByRole('button', { name: 'Done' }).click()
      await page.getByText('.internal.test', { exact: true }).waitFor()
      await button('Save changes').click()
      await button('Save changes').waitFor({ state: 'detached' })
      assert.equal(await secret.inputValue(), '')
      assert.deepEqual(await sticksOut(page), [])
      assert.deepEqual(errors, [])
      await page.close()
    }
  }
  for (const viewport of [DESKTOP, PHONE]) {
    for (const scheme of ['dark', 'light'] as const) {
      const { page, errors } = await open(browser, 'tour/new', { viewport, scheme })
      const dialog = page.getByRole('dialog')
      const action = (name: string) => dialog.getByRole('button', { name, exact: true })
      await dialog.getByText('Welcome to RChat', { exact: true }).first().waitFor()
      assert.equal(await dialog.locator('[aria-current="step"]').count(), 1)
      await action('Next').click()
      await action('Next').click()
      await page.keyboard.press('Escape')
      await dialog.waitFor({ state: 'hidden' })
      await page.reload()
      await page.getByText('Open account settings').click()
      await action('Show the tour again').click()
      await dialog.getByRole('heading', { name: 'Choose what you see' }).waitFor()
      await action('Back').click()
      await dialog.getByText(/keeps uploads for 1 day/).waitFor()
      await action('Next').focus()
      await page.keyboard.press('Enter')
      await page.keyboard.press('Enter')
      await dialog.getByRole('heading', { name: 'Make RChat yours' }).waitFor()
      await action('Next').click()
      await action('Join by invite').waitFor()
      assert.deepEqual(await sticksOut(page), [])
      await action('Finish').click()
      await dialog.waitFor({ state: 'hidden' })
      await page.reload()
      await page.getByText('Open account settings').waitFor()
      assert.equal(await dialogs(page), 0)
      assert.equal(await page.getByText('Take the tour').count(), 0)
      assert.deepEqual(errors, [])
      await page.close()
    }
  }
  {
    const { page, errors } = await open(browser, 'tour/existing', {})
    await page.getByText('Take the tour').waitFor()
    assert.equal(await dialogs(page), 0)
    await page.getByRole('button', { name: 'Dismiss' }).click()
    await page.reload()
    await page.getByText('Open account settings').waitFor()
    assert.equal(await page.getByText('Take the tour').count(), 0)
    assert.deepEqual(errors, [])
    await page.close()
  }
  {
    const { page, errors } = await open(browser, 'tour/phrase', {})
    await page.getByText(/Backup phrase set on/).waitFor()
    await page.getByRole('button', { name: 'Next' }).click()
    await page.getByRole('heading', { name: 'Welcome to RChat' }).waitFor()
    assert.deepEqual(errors, [])
    await page.close()
  }

  for (const leave of [false, true]) {
    const { page, errors } = await open(browser, 'settings/general', { desktop: true })
    await page.getByRole('combobox', { name: 'Search settings' }).fill('weekly builds')
    await page.keyboard.press('Enter')
    await page.locator('[data-section-body="desktop"]:visible').waitFor()
    const row = page.locator('#row-user_updates')
    assert.equal(await row.count(), 0)
    if (leave) await page.locator('[data-settings-section="general"]').click()
    await page.evaluate(() => window.dispatchEvent(new Event('preferences-ready')))
    await row.waitFor({ state: 'attached' })
    if (leave) {
      assert(await row.isHidden())
      assert.equal(await row.getAttribute('data-flash'), null)
      assert(await page.locator('[data-section-body="general"]').isVisible())
    } else {
      await flashes(page, 'row-user_updates')
      assert(await row.evaluate(node => node === document.activeElement))
      await row.getByRole('button', { name: 'Check for updates' }).click()
      await row.getByText('No newer version on this channel').waitFor()
      await page.getByRole('button', { name: 'Choose programs' }).click()
      const programs = page.getByRole('dialog', { name: 'Streamer mode programs' })
      await programs.getByLabel('Program name').fill('Recorder')
      await programs.getByRole('button', { name: 'Add', exact: true }).click()
      await programs.getByText('2 of 32 selected').waitFor()
      await programs.getByRole('button', { name: 'Cancel' }).click()
      assert.deepEqual(await sticksOut(page), [])
    }
    assert.deepEqual(errors, [])
    await page.close()
  }

  // Server settings can open independently of the account's active dialog.
  for (const viewport of [DESKTOP, PHONE]) {
    const { page, errors, configRequests } = await open(browser, 'push/channels', { viewport })
    const offer = page.locator('[data-push-offer]')
    await offer.getByRole('button', { name: 'Enable notifications', exact: true }).waitFor()
    assert.equal(await offer.getAttribute('aria-label'), 'Background notifications')
    const hide = offer.getByRole('button', { name: 'Hide this prompt', exact: true })
    assert.equal(await hide.innerText(), 'Hide this prompt')
    assert(
      await offer.evaluate(el => ['static', 'relative'].includes(getComputedStyle(el).position)),
      'The notification offer must be part of the page flow'
    )
    await openPeerSettings(page)
    const dialog = page.getByRole('dialog', { name: 'Server settings' })
    await dialog.waitFor()
    const { layout, frame } = await measure(page)
    assert.deepEqual(
      layoutIssues(
        layout.filter(node => node.layer),
        frame
      ).map(describeIssue),
      []
    )
    assert.equal(await offer.count(), 0)
    await dialog.getByRole('button', { name: 'Close', exact: true }).click()
    await offer.waitFor()
    await hide.press('Enter')
    await offer.waitFor({ state: 'detached' })
    assert.equal(configRequests(), 1)
    assert.deepEqual(errors, [])
    await page.close()
  }

  for (const viewport of [DESKTOP, PHONE]) {
    for (const scheme of ['dark', 'light'] as const) {
      const { page, errors } = await open(browser, 'enroll', { viewport, scheme })
      const dialog = page.getByRole('dialog', { name: 'Add a P2P identity' })
      const body = dialog.locator(':scope > div')
      const trust = dialog.getByRole('button', { name: 'I trust this app' })
      await trust.waitFor()
      // Catch a zero basis even on engines that size 0% from the content here.
      assert.equal(await body.evaluate(el => getComputedStyle(el).flexBasis), 'auto')
      assert.ok(
        await body.evaluate(el => el.scrollHeight <= el.clientHeight + 1),
        'The P2P trust prompt and actions should fit without scrolling'
      )
      // Keep the prompt between the title bar and keyboard and scroll to the final action.
      await page.evaluate(() => document.documentElement.style.setProperty('--app-height', '200px'))
      assert.ok(
        await body.evaluate(el => el.scrollHeight > el.clientHeight && el.clientHeight > 48)
      )
      const panel = await dialog.boundingBox()
      assert(panel && panel.y >= 32 && panel.y + panel.height <= 200)
      await trust.scrollIntoViewIfNeeded()
      const action = await trust.boundingBox()
      assert(action && action.y >= panel.y && action.y + action.height <= panel.y + panel.height)
      await dialog.getByRole('button', { name: 'Cancel' }).click()
      await dialog.waitFor({ state: 'detached' })
      assert.deepEqual(errors, [])
      await page.close()
    }
  }

  {
    // The first prompt in DOM order opens last. The native top layer must
    // receive Tab and Escape before the preview or its owning page.
    const { page, errors } = await open(browser, 'prompts')
    const trigger = page.getByRole('button', { name: 'Open prompts' })
    await trigger.click()
    const prompt = page.getByRole('dialog', { name: 'Confirm' })
    await prompt.waitFor()
    assert(
      await prompt
        .getByRole('button', { name: 'Cancel' })
        .evaluate(el => el === document.activeElement)
    )
    await page.keyboard.press('Shift+Tab')
    assert(
      await prompt
        .getByRole('button', { name: 'Allow' })
        .evaluate(el => el === document.activeElement)
    )
    await page.keyboard.press('Escape')
    await prompt.waitFor({ state: 'detached' })
    const preview = page.getByRole('dialog', { name: 'Preview' })
    assert(
      await preview
        .getByRole('button', { name: 'Done' })
        .evaluate(el => el === document.activeElement)
    )
    await page.keyboard.press('Escape')
    await preview.waitFor({ state: 'detached' })
    assert(await trigger.evaluate(el => el === document.activeElement))
    assert.deepEqual(errors, [])
    await page.close()
  }

  {
    const { page, errors } = await open(browser, 'anchor')
    const trigger = page.getByRole('button', { name: 'Open options' })
    const panel = page.getByRole('dialog', { name: 'Options' })
    const draft = panel.getByRole('textbox', { name: 'Draft' })
    await trigger.click()
    await draft.fill('Keep this draft')
    // The layout viewport stays wide while the app moves under a taller title
    // bar and the bottom of the window is covered by a virtual keyboard.
    await page.evaluate(() => {
      const root = document.documentElement
      root.style.setProperty('--safe-top', '48px')
      root.style.setProperty('--app-height', '380px')
    })
    await page.waitForFunction(() => {
      const panel = document.querySelector('.app-anchored')
      if (!panel) return false
      const rect = panel.getBoundingClientRect()
      return rect.top >= 56 && rect.bottom <= 372 && panel.scrollHeight > panel.clientHeight
    })
    await page.setViewportSize(PHONE)
    await page.locator('[data-sheet][aria-modal="true"]').waitFor()
    assert.equal(await draft.inputValue(), 'Keep this draft')
    assert(await draft.evaluate(el => el === document.activeElement))
    await page.keyboard.press('Shift+Tab')
    assert(
      await panel
        .getByRole('button', { name: 'Option 18' })
        .evaluate(el => el === document.activeElement)
    )
    await page.setViewportSize(DESKTOP)
    await page.locator('.app-anchored').waitFor()
    assert.equal(await panel.getAttribute('aria-modal'), null)
    assert.equal(await draft.inputValue(), 'Keep this draft')
    await page.keyboard.press('Escape')
    await panel.waitFor({ state: 'hidden' })
    assert(await trigger.evaluate(el => el === document.activeElement))
    assert.deepEqual(errors, [])
    await page.close()
  }

  for (const viewport of [PHONE, DESKTOP]) {
    const { page, errors } = await open(browser, 'fields', { viewport })
    const select = page.getByRole('combobox', { name: 'Standard' })
    await select.waitFor()
    for (const mode of ['dark', 'light', 'black'] as const) {
      const scheme = mode === 'light' ? 'light' : 'dark'
      await page.emulateMedia({ colorScheme: scheme === 'light' ? 'dark' : 'light' })
      const colors = schemeFor('#007c77', mode)
      await page.evaluate(
        ({ scheme, colors }) => {
          const root = document.documentElement
          root.dataset.theme = scheme
          for (const [key, value] of Object.entries(colors))
            root.style.setProperty('--color-' + key, value)
        },
        { scheme, colors }
      )
      for (const zoom of [0.8, 1, 1.4]) {
        await page.evaluate(
          scale => document.documentElement.style.setProperty('--app-zoom', String(scale)),
          zoom
        )
        const { audit, layout } = await measure(page)
        const fields = audit.filter(node => node.field)
        assert.equal(fields.filter(node => node.field?.select).length, 3)
        assert.equal(fields.filter(node => node.field?.option).length, 3)
        assert(fields.some(node => node.field?.placeholder))
        assert.deepEqual(auditIssues(fields).map(describeAudit), [])
        assert(!JSON.stringify({ audit, layout }).includes('Private'))
        assert.equal(
          await page
            .getByLabel('Unavailable', { exact: true })
            .evaluate(el => getComputedStyle(el).opacity),
          '1'
        )
      }
    }
    // Nested cards can leave only 160px for a switch on a small phone.
    await page.evaluate(() => document.documentElement.style.setProperty('--app-zoom', '2'))
    const narrow = page.getByRole('switch', { name: 'Text-only channel' })
    const row = await narrow.evaluate(el => {
      const label = el.firstElementChild!.getBoundingClientRect()
      const toggle = el.lastElementChild!.getBoundingClientRect()
      const box = el.getBoundingClientRect()
      return {
        width: label.width,
        gap: toggle.top - label.bottom,
        overflow: toggle.right - box.right,
      }
    })
    assert(row.width >= 100 && row.gap >= 0 && row.overflow <= 0, JSON.stringify(row))
    await page.evaluate(() => document.documentElement.style.removeProperty('--app-zoom'))
    await page.emulateMedia({ forcedColors: 'active' })
    await page.keyboard.press('Tab')
    await select.focus()
    assert(
      await select.evaluate(el => {
        const style = getComputedStyle(el)
        return style.forcedColorAdjust === 'auto' && parseFloat(style.outlineWidth) >= 2
      })
    )
    await page.close()
    assert.deepEqual(errors, [])
  }

  {
    // A fresh account follows live device changes until a manual override.
    const { page, errors } = await open(browser, 'settings/general', { device: true })
    const stopped = page.locator(':root[data-motion-policy="off"]:not([data-motion])')
    await stopped.waitFor({ state: 'attached' })
    const toggle = page.getByRole('switch', { name: 'Animations', exact: true })
    assert.equal(await toggle.getAttribute('aria-checked'), 'true')
    await page.emulateMedia({ reducedMotion: 'no-preference' })
    await page.clock.runFor(500)
    await page.locator(`:root[data-motion="${ANIM_DEFAULT.style}"]`).waitFor({ state: 'attached' })
    await page.emulateMedia({ reducedMotion: 'reduce' })
    await stopped.waitFor({ state: 'attached' })
    const choices = page.getByRole('radiogroup', { name: 'Motion', exact: true })
    const follow = choices.getByRole('radio', { name: 'Follow my device' })
    const force = choices.getByRole('radio', { name: 'Play motion anyway' })
    await follow.focus()
    await page.keyboard.press('ArrowLeft')
    assert(await force.evaluate(el => el === document.activeElement))
    assert.equal(await force.getAttribute('aria-checked'), 'false')
    assert.equal(await follow.getAttribute('aria-checked'), 'true')
    await page.keyboard.press('Home')
    assert(await follow.evaluate(el => el === document.activeElement))
    await page.keyboard.press('End')
    await page.keyboard.press('Enter')
    await page.locator(`:root[data-motion="${ANIM_DEFAULT.style}"]`).waitFor({ state: 'attached' })
    await toggle.click()
    await stopped.waitFor({ state: 'attached' })
    await page.emulateMedia({ reducedMotion: 'no-preference' })
    assert.equal(await toggle.getAttribute('aria-checked'), 'false')
    assert.deepEqual(errors, [])
    await page.close()
  }

  // Every dialog fits both screens in both themes.
  for (const viewport of [DESKTOP, PHONE])
    for (const scheme of ['dark', 'light'] as const)
      for (const hash of [
        'settings/general',
        'settings/profile',
        'settings/network',
        'server',
        'p2p/channels',
      ]) {
        const { page, errors, configRequests } = await open(browser, hash, { viewport, scheme })
        const box = await page.locator('[role="dialog"]').boundingBox()
        assert(box)
        if (viewport === PHONE) {
          assert.deepEqual([box.x, box.width], [0, PHONE.width])
          assert.equal(Math.round(box.y + box.height), PHONE.height)
        } else assert.equal(box.width, 1120)
        if (hash === 'settings/general') {
          const shortcuts = page.locator('#row-user_shortcuts')
          await shortcuts.getByRole('button', { name: 'Add a key' }).first().waitFor()
          await checkAppearance(page)
          const relays = page.locator('#row-user_relays')
          const lefts = await relays
            .locator('h2, p, form input')
            .evaluateAll(nodes => nodes.slice(0, 3).map(n => n.getBoundingClientRect().left))
          assert.equal(lefts.length, 3)
          assert(
            lefts.every(left => left === lefts[0]),
            JSON.stringify(lefts)
          )
        }
        if (hash === 'settings/general' || hash === 'settings/profile') {
          if (hash === 'settings/profile')
            await page.getByRole('heading', { name: 'Sign-in methods' }).waitFor()
          const { audit, layout, frame } = await measure(page)
          assert.deepEqual(layoutIssues(layout, frame).map(describeIssue), [])
          assert.deepEqual(auditIssues(audit).map(describeAudit), [])
        }
        if (hash === 'settings/network') {
          const proxy = page.locator('#row-user_web_proxy [role="switch"]')
          const address = page.getByText('2001:db8:aaaa:bbbb:cccc:dddd:eeee:ffff')
          assert.equal(configRequests(), 0)
          await proxy.click()
          assert.equal(await proxy.getAttribute('aria-checked'), 'true')
          await page.getByRole('button', { name: 'Apply and reload' }).waitFor()
          await page.getByRole('button', { name: 'Check', exact: true }).click()
          await address.waitFor()
          assert.equal(configRequests(), 1)
          assert.deepEqual(await sticksOut(page), [])
          await page.getByRole('button', { name: 'Hide address' }).click()
          await address.waitFor({ state: 'detached' })
          await page.locator('#row-user_web_proxy').getByRole('button', { name: 'Cancel' }).click()
          assert.equal(await proxy.getAttribute('aria-checked'), 'false')
        }
        if (hash === 'p2p/channels') {
          const kind = page.getByRole('combobox', { name: 'New channel type' })
          await kind.selectOption('voice')
          for (const zoom of [0.8, 1, 1.4]) {
            await page.evaluate(
              scale => document.documentElement.style.setProperty('--app-zoom', String(scale)),
              zoom
            )
            // Compare with the same native select at its intrinsic width, including
            // the platform's own arrow and padding, without reading option labels.
            const size = await kind.evaluate(el => {
              if (!(el instanceof HTMLSelectElement)) throw new Error('Expected a native select')
              const width = el.offsetWidth
              const style = el.style.flex
              el.style.flex = 'none'
              const needed = el.offsetWidth
              el.style.flex = style
              return { width, needed }
            })
            assert(size.width >= size.needed, JSON.stringify({ viewport, zoom, size }))
            assert.deepEqual(await sticksOut(page), [])
          }
          await page.evaluate(() => document.documentElement.style.removeProperty('--app-zoom'))
        }
        assert.deepEqual(await sticksOut(page), [])
        assert.equal(
          await page.evaluate(() => document.documentElement.scrollWidth),
          viewport.width
        )
        assert.deepEqual(errors, [])
        await page.close()
      }

  // Push to talk starts the same recorder as the keyboard shortcuts list. A hidden
  // settings section must release its listener so it cannot capture the next key.
  for (const viewport of [DESKTOP, PHONE]) {
    const { page, errors } = await open(browser, 'settings/general', { viewport })
    const keys = page.locator('#row-user_shortcuts')
    const prompt = page.getByText(/Press a key or a gamepad button/)
    const talk = page.getByRole('radio', { name: 'Push to talk', exact: true })
    if (viewport === PHONE) {
      await talk.tap()
      assert.equal(await prompt.count(), 0)
      await keys.getByRole('button', { name: 'Set a push to talk key' }).tap()
    } else await talk.click()
    await prompt.waitFor()
    assert.equal(await keys.getByText(/Escape cancels/).count(), 1)
    assert(
      await prompt.evaluate(el => {
        const box = el.getBoundingClientRect()
        const pane = el.closest('[data-settings-scroll="content"]')!.getBoundingClientRect()
        return box.top >= pane.top - 1 && box.bottom <= pane.bottom + 1
      })
    )
    await page.keyboard.press('F9')
    await keys.getByRole('button', { name: 'Remove F9 from Push to talk' }).waitFor()
    await keys.getByRole('button', { name: 'Add a key' }).first().click()
    await prompt.waitFor()
    if (viewport === PHONE) await page.getByRole('button', { name: 'Back' }).tap()
    else await page.locator('[data-settings-section="information"]').click()
    await prompt.waitFor({ state: 'detached' })
    await page.keyboard.press('Escape')
    assert.equal(await dialogs(page), 0)
    assert.deepEqual(errors, [])
    await page.close()
  }

  // A real scrolling page under the modal catches wheel input escaping either edge.
  for (const viewport of [DESKTOP, PHONE]) {
    const { page, errors } = await open(browser, 'settings/general', { viewport })
    const pane = page.locator('[data-settings-scroll="content"]')
    await pane.waitFor()
    await page.evaluate(() => {
      document.documentElement.style.overflow = 'auto'
      document.body.style.overflow = 'visible'
      document.body.style.height = '400vh'
      window.scrollTo(0, 450)
    })
    const background = await page.evaluate(() => scrollY)
    assert(background > 0)
    const center = await pane.boundingBox()
    assert(center)
    await page.mouse.move(center.x + center.width / 2, center.y + center.height / 2)
    await pane.evaluate(el => {
      el.scrollTop = 0
    })
    await page.mouse.wheel(0, 200)
    await page.waitForFunction(
      () => (document.querySelector('[data-settings-scroll="content"]')?.scrollTop ?? 0) > 0
    )
    for (const direction of [-1, 1]) {
      await pane.evaluate((el, d) => {
        el.scrollTop = d < 0 ? 0 : el.scrollHeight
      }, direction)
      for (let i = 0; i < 3; i++) await page.mouse.wheel(0, direction * 750)
      await page.evaluate(
        () =>
          new Promise<void>(resolve =>
            requestAnimationFrame(() => requestAnimationFrame(() => resolve()))
          )
      )
      assert.equal(await page.evaluate(() => scrollY), background)
    }
    assert.deepEqual(errors, [])
    await page.close()
  }

  {
    // A navigation click only scrolls. A search result also focuses and marks the hit.
    const { page, errors } = await open(browser, 'settings/general')
    await page.locator('[data-settings-part="user_streamer"]').click()
    await page.locator('#row-user_streamer').waitFor()
    assert.equal(await page.locator('[data-setting-row][data-flash]').count(), 0)
    const highlight = page.locator('#row-user_streamer')
    assert.equal(await highlight.evaluate(row => getComputedStyle(row).animationName), 'none')
    // The theme chooser and switch rows should share the same text inset.
    const labelOffset = (id: string, label: string) =>
      page
        .locator(`#row-${id}`)
        .getByText(label, { exact: true })
        .evaluate(el => {
          const row = el.closest('[data-setting-row]')!
          return el.getBoundingClientRect().left - row.getBoundingClientRect().left
        })
    const offsets = await Promise.all([
      labelOffset('user_theme', 'Theme'),
      labelOffset('user_streamer', 'Streamer mode'),
      labelOffset('user_animations', 'Animations'),
    ])
    assert(
      offsets.every(x => x === offsets[0] && x > 0),
      JSON.stringify(offsets)
    )
    assert.equal(
      offsets[0],
      await page.evaluate(
        () => parseFloat(getComputedStyle(document.documentElement).fontSize) * 0.75
      )
    )
    assert(await page.locator('#row-user_streamer').isVisible())
    await page.waitForFunction(
      () => !document.getElementById('row-user_streamer')?.hasAttribute('data-flash')
    )
    await page.locator('#row-user_status').scrollIntoViewIfNeeded()
    await page.locator('[data-settings-part="user_streamer"]').click()
    await page.locator('#row-user_streamer').waitFor()
    assert.equal(await page.locator('[data-setting-row][data-flash]').count(), 0)
    const relayLink = page.locator('[data-settings-part="user_relays"]')
    await relayLink.click()
    const relay = page.locator('#row-user_relays')
    assert.equal(await relay.getAttribute('data-flash'), null)
    for (const target of [relayLink, relay]) {
      assert.equal(await target.evaluate(el => el.matches(':focus-visible')), false)
      assert.equal(await target.evaluate(el => getComputedStyle(el).outlineStyle), 'none')
    }
    assert.equal(
      await relay.evaluate(el => getComputedStyle(el).backgroundColor),
      'rgba(0, 0, 0, 0)'
    )
    await page.keyboard.press('ArrowUp')
    assert(await page.locator('nav :focus-visible').count())
    // Activating the outline with the keyboard moves focus to the requested setting.
    await relayLink.press('Enter')
    await flashes(page, 'row-user_relays')
    assert(await relay.evaluate(row => row === document.activeElement))
    // Repeated searches move focus to the selected row each time.
    for (let i = 0; i < 2; i++) {
      await page.getByRole('combobox', { name: 'Search settings' }).fill('light theme')
      await page.keyboard.press('Enter')
      await flashes(page, 'row-user_theme')
      assert(await page.locator('#row-user_theme').evaluate(row => row === document.activeElement))
      await page.waitForFunction(
        () => !document.getElementById('row-user_theme')?.hasAttribute('data-flash')
      )
    }
    // Without motion the flash has no fade.
    const fades = await page
      .locator('#row-user_theme')
      .evaluate(e => getComputedStyle(e).transitionDuration)
    assert.equal(fades, '0s')
    // Tab stays inside, Esc clears the search, then closes.
    for (let i = 0; i < 60; i++) {
      await page.keyboard.press('Tab')
      assert(
        await page.evaluate(() =>
          document.querySelector('[role="dialog"]')!.contains(document.activeElement)
        )
      )
    }
    await page.getByRole('combobox', { name: 'Search settings' }).fill('zzz')
    await page.keyboard.press('Escape')
    assert.equal(await page.getByRole('combobox', { name: 'Search settings' }).inputValue(), '')
    await page.keyboard.press('Escape')
    assert.equal(await dialogs(page), 0)
    assert.deepEqual(errors, [])
    await page.close()
  }

  {
    // With motion the flash fades.
    const { page } = await open(browser, 'settings/general', { anim: true })
    const fades = await page
      .locator('#row-user_theme')
      .evaluate(e => getComputedStyle(e).transitionDuration)
    assert.equal(fades, '0.18s')
    await page.close()
  }

  // Only the current screen owns results. The keyboard stays in the field until commitment.
  for (const viewport of [DESKTOP, PHONE]) {
    const { page, errors } = await open(browser, 'settings/general', { viewport })
    if (viewport === PHONE) await page.getByRole('button', { name: 'Search settings' }).tap()
    else await page.keyboard.press('/')
    const field = page.getByRole('combobox', { name: 'Search settings' })
    const list = page.getByRole('listbox', { name: 'Search results' })
    const active = list.getByRole('option', { selected: true })
    await field.waitFor()
    assert(await field.evaluate(node => node === document.activeElement))
    if (viewport === PHONE) {
      await page.evaluate(() => document.documentElement.style.setProperty('--app-zoom', '0.8'))
      const { audit } = await measure(page)
      const search = audit.filter(node => node.field && node.label.startsWith('input[combobox]'))
      assert.equal(search.length, 1)
      assert(search[0].field?.touch)
      assert.deepEqual(auditIssues(search).map(describeAudit), [])
      await page.evaluate(() => document.documentElement.style.removeProperty('--app-zoom'))
    }
    await field.fill('appearance')
    assert.equal(await page.locator('[role=listbox][aria-label="Search results"]').count(), 1)
    assert.equal(await list.getAttribute('id'), await field.getAttribute('aria-controls'))
    const first = await active.getAttribute('id')
    await page.keyboard.press('ArrowDown')
    assert.notEqual(await active.getAttribute('id'), first)
    assert.equal(await active.getAttribute('id'), await field.getAttribute('aria-activedescendant'))
    assert(await field.evaluate(node => node === document.activeElement))
    await page.keyboard.press('Home')
    assert.equal(await active.getAttribute('id'), first)
    await page.keyboard.press('End')
    assert.equal(
      await active.getAttribute('id'),
      await list.getByRole('option').last().getAttribute('id')
    )
    await field.fill('zzzzzzz')
    await page.getByText('No settings found').waitFor()
    assert.equal(await field.getAttribute('aria-activedescendant'), null)
    await page.getByRole('button', { name: 'Clear search' }).click()
    assert(await field.evaluate(node => node === document.activeElement))
    assert.equal(await list.count(), 0)
    await field.fill('battery saver')
    await field.dispatchEvent('keydown', { key: 'Enter', isComposing: true, bubbles: true })
    assert.equal(await field.inputValue(), 'battery saver')
    await page.keyboard.press('Enter')
    await flashes(page, 'row-user_animations')
    assert(
      await page.locator('#row-user_animations').evaluate(row => row === document.activeElement)
    )
    assert.deepEqual(errors, [])
    await page.close()
  }

  {
    // Focus goes back to the opener after a deep link that focused a field.
    const { page, errors } = await open(browser, 'focus')
    await page.locator('[data-opener]').focus()
    await page.keyboard.press('Enter')
    await page.getByLabel('About me').waitFor()
    assert.equal(await page.evaluate(() => document.activeElement?.tagName), 'TEXTAREA')
    await page.keyboard.press('Escape')
    assert.equal(await dialogs(page), 0)
    assert(await page.locator('[data-opener]').evaluate(e => e === document.activeElement))
    assert.deepEqual(errors, [])
    await page.close()
  }

  {
    // A dialog inside a blurred large dialog places itself against the screen, not the backdrop.
    const { page, errors } = await open(browser, 'nested', { anim: true })
    await page.getByRole('button', { name: 'Open inner' }).click()
    const backdrop = page.getByRole('dialog', { name: 'Inner' }).locator('xpath=..')
    const box = await backdrop.boundingBox()
    assert(box)
    assert.deepEqual([box.y, box.y + box.height], [32, DESKTOP.height])
    const blurred = await page.evaluate(() =>
      [...document.querySelectorAll('*')]
        .filter(e => getComputedStyle(e).backdropFilter !== 'none')
        .map(e => e.childElementCount)
    )
    // Both the full-size and the compact dialog blur through childless siblings.
    assert.deepEqual(blurred, [0, 0])
    const inner = page.getByRole('dialog', { name: 'Inner' })
    const outer = page.getByRole('dialog', { name: 'Outer' })
    const position = await outer.evaluate(el => {
      const spacer = document.createElement('div')
      spacer.style.height = '1800px'
      el.append(spacer)
      el.scrollTop = 320
      return el.scrollTop
    })
    assert(position > 0)
    await inner.hover()
    await page.mouse.wheel(0, -900)
    await page.evaluate(
      () =>
        new Promise<void>(resolve =>
          requestAnimationFrame(() => requestAnimationFrame(() => resolve()))
        )
    )
    assert.equal(await outer.evaluate(el => el.scrollTop), position)
    await outer.evaluate(el => {
      el.lastElementChild?.remove()
      el.scrollTop = 0
    })
    const close = inner.getByRole('button', { name: 'Close', exact: true })
    await close.focus()
    await page.keyboard.press('Shift+Tab')
    assert(
      await inner
        .getByRole('radio', { name: 'Current' })
        .evaluate(e => e === document.activeElement)
    )
    await page.keyboard.press('Tab')
    assert(await close.evaluate(e => e === document.activeElement))
    await page.keyboard.press('Escape')
    await inner.waitFor({ state: 'hidden' })
    assert.equal(await dialogs(page), 1)
    assert(
      await page
        .getByRole('button', { name: 'Open inner' })
        .evaluate(e => e === document.activeElement)
    )
    await page.getByRole('button', { name: 'Open sheet' }).click()
    const sheet = page.getByRole('dialog', { name: 'Options' })
    await sheet.waitFor()
    await page.keyboard.press('Shift+Tab')
    assert(
      await sheet.getByRole('button', { name: 'Last' }).evaluate(e => e === document.activeElement)
    )
    await page.keyboard.press('Tab')
    assert(
      await sheet.getByRole('button', { name: 'First' }).evaluate(e => e === document.activeElement)
    )
    await page.keyboard.press('Escape')
    await sheet.waitFor({ state: 'hidden' })
    assert.equal(await dialogs(page), 1)
    assert(
      await page
        .getByRole('button', { name: 'Open sheet' })
        .evaluate(e => e === document.activeElement)
    )
    // A release on the scrim after selecting text or a drag isn't a click to dismiss.
    await page.mouse.move(390, 300)
    await page.mouse.down()
    await page.mouse.move(15, 300)
    await page.mouse.up()
    assert.equal(await dialogs(page), 1)
    await page.mouse.down()
    await page.mouse.move(15, 420)
    await page.mouse.up()
    assert.equal(await dialogs(page), 1)
    await page.mouse.click(15, 420)
    assert.equal(await dialogs(page), 0)
    assert.deepEqual(errors, [])
    await page.close()
  }

  {
    // Hosted server settings: every section opens, Esc and the backdrop close them.
    const { page, errors } = await open(browser, 'server')
    const sections = await page
      .locator('[data-settings-section]')
      .evaluateAll(list => list.map(e => e.getAttribute('data-settings-section')))
    assert.equal(sections[0], 'invites')
    assert(sections.includes('delete'))
    for (const id of sections) {
      await page.locator(`[data-settings-section="${id}"]`).click()
      await page.locator(`[data-settings-section="${id}"][aria-current="page"]`).waitFor()
    }
    await page.keyboard.press('Escape')
    assert.equal(await dialogs(page), 0)
    await page.evaluate(() =>
      (
        window as never as {
          fixture: { shown: { store: { getState: () => { openDialog: (d: object) => void } } } }
        }
      ).fixture.shown.store
        .getState()
        .openDialog({ kind: 'server_settings', server: 'garden' })
    )
    await page.getByRole('dialog', { name: 'Server Settings' }).waitFor()
    await page.mouse.click(20, 400)
    assert.equal(await dialogs(page), 0)
    assert.deepEqual(errors, [])
    await page.close()
  }

  {
    // A dialog that takes the place of Server Settings gets the focus, and its back action opens
    // Server Settings at the section it came from.
    const { page, errors } = await open(browser, 'server')
    for (const [section, button, dialog] of [['integrations', 'Webhooks', 'Webhooks']] as const) {
      await page.locator(`[data-settings-section="${section}"]`).click()
      await page.getByRole('button', { name: button, exact: true }).focus()
      await page.keyboard.press('Enter')
      const opened = page.getByRole('dialog', { name: dialog })
      await opened.waitFor()
      assert(await opened.evaluate(e => e.contains(document.activeElement)))
      const tabs = opened.getByRole('tablist', { name: 'Webhook direction' })
      const incoming = tabs.getByRole('tab', { name: 'Incoming' })
      const outgoing = tabs.getByRole('tab', { name: 'Outgoing' })
      await incoming.focus()
      await page.keyboard.press('ArrowRight')
      assert(await outgoing.evaluate(el => el === document.activeElement))
      assert.equal(await outgoing.getAttribute('aria-selected'), 'true')
      assert.equal(await incoming.getAttribute('tabindex'), '-1')
      await page.keyboard.press('ArrowRight')
      assert(await incoming.evaluate(el => el === document.activeElement))
      assert.equal(await incoming.getAttribute('aria-selected'), 'true')
      await page.keyboard.press('Escape')
      await page.locator(`[data-settings-section="${section}"][aria-current="page"]`).waitFor()
    }
    assert.deepEqual(errors, [])
    await page.close()
  }

  {
    // The manager sees both changes as soon as the server answers, without a socket update.
    for (const viewport of [DESKTOP, PHONE]) {
      const { page, errors } = await open(browser, 'server', {
        viewport,
        scheme: viewport === PHONE ? 'light' : 'dark',
      })
      if (viewport === PHONE) await page.locator('[data-settings-section="invites"]').tap()
      const controls = page.locator('[data-invite-pause]')
      const writes: unknown[] = []
      await page.route('**/servers/garden/invites/pause', async route => {
        const request = route.request()
        writes.push([request.method(), request.postDataJSON()])
        await route.fulfill({ json: request.method() === 'PUT' ? { until: null } : { ok: true } })
      })
      await controls.getByLabel('Pause for').selectOption({ label: 'Until I resume' })
      await controls.getByRole('button', { name: 'Pause invites' }).click()
      await controls.getByText('Invites are paused until you resume them.').waitFor()
      await controls.getByRole('button', { name: 'Resume invites' }).click()
      await controls.getByRole('button', { name: 'Pause invites' }).waitFor()
      assert.deepEqual(writes, [
        ['PUT', { hours: null }],
        ['DELETE', null],
      ])
      assert.deepEqual(errors, [])
      await page.close()
    }
  }

  {
    // Returning to a list reads what changed while another section was open and keeps its filters.
    const { page, errors } = await open(browser, 'server')
    const section = (id: string) => page.locator(`[data-settings-section="${id}"]`).click()
    await page.getByText('No invites yet.').waitFor()
    await page.route('**/servers/garden/audit*', route => route.fulfill({ json: [] }))
    await page.route('**/servers/garden/passwords*', route =>
      route.fulfill({
        json: {
          closed: false,
          protected: false,
          permanent: false,
          permanent_id: null,
          earlier_next: null,
          next: null,
          passwords: [
            {
              id: 1,
              kind: 'link',
              label: 'Game night',
              created_by: 'reader',
              created_at: 1,
              uses: 0,
              status: 'live',
              stopped: null,
              channel_id: null,
              expires_at: null,
              max_uses: null,
              link: null,
              tail: null,
            },
          ],
        } satisfies ServerPasswords,
      })
    )
    await section('audit')
    await page.getByText('Nothing has been logged yet.').waitFor()
    const target = page.getByRole('searchbox', { name: 'Target name' })
    await target.fill('Garden')
    await page.getByText('Nothing matches these filters.').waitFor()
    await section('invites')
    await page.getByText('Game night #1', { exact: true }).waitFor()
    const refreshed = page.waitForResponse(response => {
      const url = new URL(response.url())
      return (
        url.pathname.endsWith('/servers/garden/audit') &&
        url.searchParams.get('target') === 'Garden'
      )
    })
    await section('audit')
    await refreshed
    assert.equal(await target.inputValue(), 'Garden')
    assert.deepEqual(errors, [])
    await page.close()
  }

  {
    // An unsaved server color holds the current section until the edit is reset.
    const { page, errors } = await open(browser, 'server')
    await page.locator('[data-settings-section="overview"]').click()
    const bar = page.getByRole('region', { name: 'Unsaved changes' })
    assert.equal(await bar.count(), 0)
    await page
      .getByRole('button', { name: /^Banner color: / })
      .first()
      .click()
    assert(await bar.getByRole('button', { name: 'Save changes' }).isEnabled())
    await page.locator('[data-settings-section="roles"]').click()
    await bar.getByText('Save or reset your changes first.').waitFor()
    assert.equal(
      await page.locator('[data-section-body]:visible').getAttribute('data-section-body'),
      'overview'
    )
    await bar.getByRole('button', { name: 'Reset' }).click()
    await page.locator('[data-settings-section="roles"]').click()
    assert.equal(await page.locator('[data-section-body]:visible').count(), 1)
    assert.equal(
      await page.locator('[data-section-body]:visible').getAttribute('data-section-body'),
      'roles'
    )
    assert.deepEqual(errors, [])
    await page.close()
  }

  {
    // An About me draft survives section changes. A P2P server name uses the shared save bar.
    const user = await open(browser, 'settings/profile')
    await user.page.getByLabel('About me').fill('Draft about me')
    await user.page.locator('[data-settings-section="general"]').click()
    assert(!(await user.page.getByLabel('About me').isVisible()))
    await user.page.locator('[data-settings-section="profile"]').click()
    assert.equal(await user.page.getByLabel('About me').inputValue(), 'Draft about me')
    assert.deepEqual(user.errors, [])
    await user.page.close()
    const p2p = await open(browser, 'p2p/overview')
    await p2p.page.getByLabel('Server name').fill('Draft name')
    await p2p.page.locator('[data-settings-section="roles"]').click()
    await p2p.page
      .getByRole('region', { name: 'Unsaved changes' })
      .getByText('Save or reset your changes first.')
      .waitFor()
    assert.equal(await p2p.page.getByLabel('Server name').inputValue(), 'Draft name')
    const search = p2p.page.getByRole('combobox', { name: 'Search settings' })
    await search.fill('roles')
    await p2p.page
      .getByRole('listbox', { name: 'Search results' })
      .getByRole('option')
      .first()
      .click()
    assert.equal(await search.inputValue(), 'roles')
    assert.equal(await p2p.page.getByLabel('Server name').inputValue(), 'Draft name')
    assert.deepEqual(p2p.errors, [])
    await p2p.page.close()
  }

  {
    // P2P server settings: a deep-linked tab opens its section; Esc and the backdrop close them.
    const { page, errors } = await open(browser, 'p2p/channels')
    await page.locator('[data-settings-section="channels"][aria-current="page"]').waitFor()
    assert.equal(await page.locator('h1').textContent(), 'Channels')
    await page.keyboard.press('Escape')
    assert.equal(await dialogs(page), 0)
    await openPeerSettings(page)
    await page.getByRole('dialog', { name: 'Server settings' }).waitFor()
    await page.mouse.click(20, 400)
    assert.equal(await dialogs(page), 0)
    assert.deepEqual(errors, [])
    await page.close()
  }

  {
    // Phones: the list of sections, a section with Back, and close from the section.
    for (const hash of ['server', 'p2p']) {
      const { page, errors } = await open(browser, hash, { viewport: PHONE })
      await page.locator('[data-screen="list"]').waitFor()
      await page.locator('[data-settings-section]').nth(1).tap()
      await page.locator('[data-screen="section"]').waitFor()
      await page.getByRole('button', { name: 'Back' }).tap()
      await page.locator('[data-screen="list"]').waitFor()
      await page.locator('[data-settings-section]').first().tap()
      await page.getByRole('button', { name: 'Close' }).tap()
      assert.equal(await dialogs(page), 0)
      assert.deepEqual(errors, [])
      await page.close()
    }
    // The list marks no entry current until one opens, and Back focuses the entry just left.
    const { page, errors } = await open(browser, 'server', { viewport: PHONE })
    await page.locator('[data-screen="list"]').waitFor()
    assert.equal(await page.locator('[aria-current="page"]').count(), 0)
    await page.locator('[data-settings-section="bans"]').tap()
    assert.equal(
      await page.locator('[data-settings-section="bans"][aria-current="page"]').count(),
      1
    )
    await page.getByRole('button', { name: 'Back' }).tap()
    await page.locator('[data-screen="list"]').waitFor()
    assert.equal(await page.locator('[aria-current="page"]').count(), 0)
    assert(
      await page
        .locator('[data-settings-section="bans"]')
        .evaluate(e => e === document.activeElement)
    )
    assert.deepEqual(errors, [])
    await page.close()
    // With one section only, it opens at once and has no Back.
    const single = await open(browser, 'server/member', { viewport: PHONE })
    await single.page.locator('[data-screen="section"]').waitFor()
    assert.equal(await single.page.locator('h1').textContent(), 'Invites')
    assert.equal(await single.page.getByRole('button', { name: 'Back' }).count(), 0)
    await single.page.getByRole('button', { name: 'Close' }).tap()
    assert.equal(await dialogs(single.page), 0)
    assert.deepEqual(single.errors, [])
    await single.page.close()
  }
  console.log('PASS settings dialogs')
} finally {
  await browser.close()
}
