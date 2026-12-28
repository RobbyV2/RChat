// Run with bun scripts/phone_swipe_browser.ts http://127.0.0.1:PORT/ and Playwright Chromium.
// Use a disposable instance with registration open and proof of work and onboarding off.
import assert from 'node:assert/strict'
import { chromium, devices, type Browser } from 'playwright-core'
import type { AuthResp, Channel, CreatedServer } from '../apps/web/app/lib/api/gen'

const site = new URL(process.argv[2])
assert(
  site.origin === 'http://127.0.0.1:' + site.port && site.href === site.origin + '/',
  'Use an isolated local RChat instance.'
)

async function post<T>(path: string, body: unknown, token?: string) {
  const response = await fetch(new URL('/api/v1' + path, site), {
    method: 'POST',
    redirect: 'error',
    headers: {
      'Content-Type': 'application/json',
      ...(token ? { Authorization: 'Bearer ' + token } : {}),
    },
    body: JSON.stringify(body),
  })
  assert(response.ok, path + ' returned HTTP ' + response.status)
  return response.json() as Promise<T>
}

const name = 'swipe' + crypto.randomUUID().slice(0, 8)
const { token } = await post<AuthResp>('/auth/register', {
  username: name,
  password: crypto.randomUUID(),
  avatar_kind: 'identicon',
})
const server = await post<CreatedServer>('/servers', { name }, token)
const first = server.channels.find(ch => ch.kind === 'text')
assert(first, 'The new server must have a text channel')
const second = await post<Channel>('/servers/' + name + '/channels', { name: 'terrace' }, token)
const sample = 'wide_code_line_'.repeat(16)
await post(
  '/channels/' + second.id + '/messages',
  { content: ['```', sample, '```'].join('\n') },
  token
)
const url = (channel: Channel) => site.href + 's/' + name + '/' + channel.id + '/'
const initial = url(first)

async function check(browser: Browser, legacy: boolean) {
  const page = await browser.newPage({
    viewport: { width: 390, height: 844 },
    userAgent: devices[legacy ? 'iPhone 13' : 'Pixel 8'].userAgent,
    isMobile: true,
    hasTouch: true,
    reducedMotion: 'reduce',
    serviceWorkers: 'block',
    storageState: {
      cookies: [],
      origins: [{ origin: site.origin, localStorage: [{ name: 'rchat_token', value: token }] }],
    },
  })
  page.setDefaultTimeout(15_000)
  const errors: Error[] = []
  page.on('pageerror', error => errors.push(error))
  if (legacy)
    await page.addInitScript(() => {
      Object.defineProperty(window, 'navigation', { value: undefined })
    })

  // Keep a real previous document behind the first channel. Back must stop at that channel.
  await page.goto(site.href + 'api/ready')
  await page.goto(initial, { waitUntil: 'domcontentloaded' })
  const nav = page.getByRole('navigation', { name: 'Phone navigation' })
  const tab = (name: string, selected?: boolean) =>
    nav.getByRole('tab', { name: new RegExp(name), selected })
  const editor = page.locator('textarea[data-composer]:visible').first()
  await editor.waitFor()
  await tab('Home', true).waitFor()
  assert(await page.evaluate(() => history.length > 1))
  assert.equal(await page.evaluate(() => !!window.navigation?.currentEntry), !legacy)
  const events = await page.evaluateHandle(() => {
    const counts = { pops: 0, escapes: 0 }
    window.addEventListener('popstate', () => counts.pops++)
    window.addEventListener('keydown', e => {
      if (e.key === 'Escape') counts.escapes++
    })
    return counts
  })
  const counts = () => events.evaluate(state => ({ ...state }))
  const touch = await page.context().newCDPSession(page)
  const drag = async (from: number, to: number, y = 420, dy = 0) => {
    const before = await counts()
    for (const part of [0, 0.5, 1])
      await touch.send('Input.dispatchTouchEvent', {
        type: part === 0 ? 'touchStart' : 'touchMove',
        touchPoints: [{ x: from + part * (to - from), y: y + part * dy }],
      })
    assert.deepEqual(await counts(), before, 'Back fired before the finger lifted')
  }
  const release = async (type: 'touchEnd' | 'touchCancel' = 'touchEnd') => {
    await touch.send('Input.dispatchTouchEvent', {
      type,
      touchPoints: [],
    })
    await page.evaluate(
      () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))
    )
  }
  const swipe = async (...args: Parameters<typeof drag>) => {
    await drag(...args)
    await release()
  }
  const right = 384
  const left = 6
  const dialog = (name: string) => page.getByRole('dialog', { name, exact: true })
  try {
    // The middle of the chat still opens both drawers, even with a Back destination.
    await swipe(90, 340)
    const navigation = dialog('Navigation')
    await navigation.getByText(second.name, { exact: true }).tap()
    await navigation.waitFor({ state: 'detached' })
    await page.waitForURL(url(second))

    // Horizontal scrolling inside the message still works from the right edge.
    const block = page.locator('pre').filter({ hasText: sample }).last()
    await block.scrollIntoViewIfNeeded()
    const box = await block.boundingBox()
    assert(box)
    const x = box.x + box.width - 2
    assert(x >= 370, 'The horizontal scroller must reach the edge gesture area')
    await swipe(x, 100, box.y + box.height / 2)
    await page.waitForFunction(el => el.scrollLeft > 0, await block.elementHandle())
    assert.equal(await page.locator('[data-drawer-panel]').count(), 0)
    assert.equal(page.url(), url(second))

    await swipe(300, 50)
    const members = dialog('Members')
    await members.waitFor()
    await swipe(left, 170)
    await members.waitFor({ state: 'detached' })
    assert.deepEqual(await counts(), { pops: 0, escapes: 1 })

    await editor.fill('Unsent swipe draft')
    await editor.blur()
    await tab('Inbox').tap()
    await tab('Inbox', true).waitFor()
    await page.getByRole('tablist', { name: 'Inbox', exact: true }).waitFor()
    await tab('You').tap()
    await page.getByRole('heading', { name: 'You' }).waitFor()

    await swipe(280, 80)
    await swipe(right, 340)
    await swipe(right, 270, 420, 180)
    await drag(right, 180)
    await release('touchCancel')
    assert.deepEqual(await counts(), { pops: 0, escapes: 1 })
    await tab('You', true).waitFor()

    // An edge swipe on the header first clears the search, then closes Settings.
    // A swipe on a Settings button itself must leave it alone.
    await page.getByRole('button', { name: 'Settings', exact: true }).tap()
    const settings = dialog('Settings')
    const title = await settings.getByText('Settings', { exact: true }).boundingBox()
    assert(title)
    const header = title.y + title.height / 2
    const search = settings.getByRole('combobox', { name: 'Search settings' })
    await search.fill('zzznomatch')
    await swipe(right, 180, header)
    assert.equal(await search.inputValue(), '')
    const row = await settings.locator('[data-settings-section]').first().boundingBox()
    assert(row)
    await swipe(row.x + row.width - 2, 180, row.y + row.height / 2)
    await swipe(right, 270, 650, -230)
    await page.waitForFunction(
      () => document.querySelector('[data-settings-scroll="nav"]')!.scrollTop > 0
    )
    assert.deepEqual(await counts(), { pops: 0, escapes: 2 })
    await swipe(right, 180, header)
    await settings.waitFor({ state: 'detached' })
    assert.deepEqual(await counts(), { pops: 0, escapes: 3 })
    await tab('You', true).waitFor()

    await swipe(right, 180)
    await tab('Inbox', true).waitFor()
    assert.deepEqual(await counts(), { pops: 1, escapes: 3 })

    // When the browser has already navigated, finger lift must not go back again.
    await tab('You').tap()
    await tab('You', true).waitFor()
    await drag(right, 180)
    await page.goBack()
    await tab('Inbox', true).waitFor()
    await release()
    assert.deepEqual(await counts(), { pops: 2, escapes: 3 })

    await swipe(left, 200)
    await tab('Home', true).waitFor()
    assert.equal(page.url(), url(second))
    assert.equal(await editor.inputValue(), 'Unsent swipe draft')
    assert.deepEqual(await counts(), { pops: 3, escapes: 3 })
    await swipe(right, 180)
    await page.waitForURL(initial)
    await swipe(right, 180)
    assert.equal(page.url(), initial)
    assert.deepEqual(await counts(), { pops: 4, escapes: 3 })
    assert.deepEqual(errors, [])
    console.log(legacy ? 'Legacy history' : 'Navigation API', 'phone swipes passed')
  } finally {
    await touch.detach()
    await page.close()
  }
}

const browser = await chromium.launch({
  executablePath: process.env.CHROMIUM_PATH,
  args: ['--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1'],
})
try {
  for (const legacy of [false, true]) await check(browser, legacy)
} finally {
  await browser.close()
}
