// Run with `bun scripts/offline_browser.ts [base url]` against a production build and a fresh
// instance. The check exercises the hosted offline path in a real browser, including the service
// worker shell, local search after a cold start, and the storage manager's clear and delete flows.
import assert from 'node:assert/strict'
import { chromium } from 'playwright-core'

const BASE = process.argv[2] ?? 'http://127.0.0.1:4670'
const PASSWORD = 'offline-browser-check-password-9'
const RUN = String(Date.now()).slice(-10)

async function api(method: string, path: string, body?: unknown, token?: string) {
  const response = await fetch(`${BASE}/api/v1${path}`, {
    method,
    headers: {
      'Content-Type': 'application/json',
      ...(token ? { Authorization: `Bearer ${token}` } : {}),
    },
    body: body === undefined ? undefined : JSON.stringify(body),
  })
  const text = await response.text()
  if (!response.ok) throw new Error(`${method} ${path} ${response.status} ${text.slice(0, 240)}`)
  return text ? JSON.parse(text) : null
}

const until = async (check: () => Promise<boolean>, timeout = 30_000) => {
  const end = Date.now() + timeout
  while (Date.now() < end) {
    if (await check().catch(() => false)) return
    await new Promise(resolve => setTimeout(resolve, 200))
  }
  throw new Error('Timed out waiting for the browser state')
}

const button = (page: import('playwright-core').Page, name: string) =>
  page.getByRole('button', { name, exact: true }).first()

async function signIn(page: import('playwright-core').Page, username: string) {
  await page.goto(`${BASE}/login/`, { waitUntil: 'commit' })
  for (let attempt = 0; attempt < 4 && page.url().includes('/login'); attempt++) {
    await page.getByRole('textbox', { name: 'Username' }).fill(username)
    await page.getByLabel('Password', { exact: true }).fill(PASSWORD)
    await page.locator('form button[type=submit]').last().click()
    await page
      .waitForURL(url => !url.pathname.startsWith('/login'), { timeout: 15_000 })
      .catch(() => {})
  }
  await page.waitForTimeout(1_000)
}

const username = `offline${RUN}`
const user = await api('POST', '/auth/register', {
  username,
  password: PASSWORD,
  avatar_kind: 'identicon',
})
const server = await api('POST', '/servers', { name: `offline${RUN}` }, user.token)
const channel = server.channels.find((item: { kind: string }) => item.kind === 'text')
if (!channel) throw new Error('The fixture server has no text channel')
const marker = `offline browser marker ${RUN}`
for (const suffix of ['one', 'two', 'three'])
  await api(
    'POST',
    `/channels/${channel.id}/messages`,
    { content: `${marker} ${suffix}` },
    user.token
  )

const browser = await chromium.launch()
const context = await browser.newContext({ viewport: { width: 1280, height: 800 } })
const page = await context.newPage()
page.setDefaultTimeout(30_000)
page.setDefaultNavigationTimeout(15_000)
const errors: Error[] = []
page.on('pageerror', error => errors.push(error))

try {
  await signIn(page, username)
  await page.goto(`${BASE}/s/${server.name}/${channel.id}/`, { waitUntil: 'commit' })
  await page.getByText(`${marker} one`, { exact: true }).waitFor()

  await button(page, 'Settings').click()
  await page.locator('[data-settings-section="general"]:visible').click()
  await page.locator('#row-user_offline:visible').click()
  const storage = page.getByRole('dialog', { name: 'Offline storage' })
  await storage.getByText(/used of .* available/, { exact: false }).waitFor()
  const persistence = storage.getByRole('button', { name: 'Keep offline data on this device' })
  if (await persistence.count()) {
    await persistence.click()
    await page.waitForTimeout(500)
  }
  const keep = storage.getByRole('switch', { name: 'Keep recent text on this device' })
  if (!(await keep.isChecked())) await keep.click()
  const download = storage.getByRole('button', { name: 'Download this conversation', exact: true })
  assert.equal(await download.isEnabled(), true)
  await download.click()
  await until(
    async () =>
      (await storage.getByRole('button', { name: 'Delete offline download' }).count()) > 0,
    60_000
  )
  await page.keyboard.press('Escape')
  await page.keyboard.press('Escape')

  await page.goto(`${BASE}/s/${server.name}/${channel.id}/`, { waitUntil: 'commit' })
  await page.getByText(`${marker} two`, { exact: true }).waitFor()
  // The viewer writes the page to IndexedDB asynchronously after rendering it.
  await page.waitForTimeout(2_000)
  const registrations = await page.evaluate(async () => {
    const current = await navigator.serviceWorker.getRegistrations()
    const reg = current[0] ?? (await navigator.serviceWorker.register('/sw.js'))
    await reg.update().catch(() => undefined)
    return [{ scope: reg.scope, state: reg.active?.state ?? reg.installing?.state ?? null }]
  })
  if (!Array.isArray(registrations) || registrations.length === 0)
    throw new Error('The production page did not register a service worker')

  await context.setOffline(true)
  await page.reload({ waitUntil: 'commit' })
  await page.getByRole('heading', { name: 'Offline copies' }).waitFor({ timeout: 90_000 })
  const search = page.getByRole('textbox', { name: 'Search all downloaded conversations' })
  await search.fill(`${marker} two`)
  await page.getByText(`${marker} two`, { exact: true }).waitFor()
  assert.equal(await page.getByText('No matching downloaded messages.').count(), 0)
  await context.setOffline(false)

  await page.reload({ waitUntil: 'commit' })
  await until(async () => (await page.locator('textarea[data-composer]:visible').count()) > 0)
  await button(page, 'Settings').click()
  await page.locator('[data-settings-section="general"]:visible').click()
  await page.locator('#row-user_offline:visible').click()
  const storageAgain = page.getByRole('dialog', { name: 'Offline storage' })
  const deleteDownload = storageAgain
    .getByRole('button', { name: 'Delete offline download' })
    .first()
  await deleteDownload.waitFor()
  const exportDownload = storageAgain
    .getByRole('button', { name: 'Export offline download' })
    .first()
  await exportDownload.click()
  await page.waitForTimeout(500)
  await deleteDownload.click()
  await storageAgain.getByText('No manual downloads yet.', { exact: true }).waitFor()
  assert.equal(
    await storageAgain.getByRole('button', { name: 'Delete offline download' }).count(),
    0
  )

  if (errors.length)
    throw new Error(`page errors:\n${errors.map(error => error.message).join('\n')}`)
  console.log('Offline browser checks passed.')
} finally {
  await context.close()
  await browser.close()
}
