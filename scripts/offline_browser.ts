// Run with `bun scripts/offline_browser.ts [base url]` against a production build and a fresh
// instance. The check exercises the hosted offline path in a real browser, including the service
// worker shell, pause and retry, cold-start search, ZIP export, and removal across restarts.
import assert from 'node:assert/strict'
import { chromium, type Page } from 'playwright-core'
import { blobReader, entryChunks, readZip } from '../apps/web/app/lib/offline/zip'
import { openAccountSettings } from './browser_account'

const BASE = (process.argv[2] ?? 'http://127.0.0.1:4670').replace(/\/$/, '')
const PASSWORD = 'offline-browser-check-password-9'
const RUN = String(Date.now()).slice(-10)

async function post(path: string, body: unknown, token?: string) {
  const request = {
    method: 'POST',
    headers: {
      'Content-Type': 'application/json',
      ...(token ? { Authorization: `Bearer ${token}` } : {}),
    },
    body: JSON.stringify(body),
  }
  for (let attempt = 0; ; attempt++) {
    const response = await fetch(`${BASE}/api/v1${path}`, request)
    const text = await response.text()
    if (response.ok) return text ? JSON.parse(text) : null
    const wait = Number(response.headers.get('Retry-After') ?? 1)
    if (response.status !== 429 || attempt >= 3 || !(wait > 0 && wait <= 10))
      throw new Error(`POST ${path} ${response.status} ${text.slice(0, 240)}`)
    await Bun.sleep(wait * 1000)
  }
}

async function signIn(page: Page, username: string, next: string) {
  await page.goto(`${BASE}/login/?next=${encodeURIComponent(next)}`, { waitUntil: 'commit' })
  for (let attempt = 0; attempt < 4 && page.url().includes('/login'); attempt++) {
    await page.getByRole('textbox', { name: 'Username' }).fill(username)
    await page.getByLabel('Password', { exact: true }).fill(PASSWORD)
    await page.locator('form button[type=submit]').last().click()
    await page
      .waitForURL(url => !url.pathname.startsWith('/login'), { timeout: 15_000 })
      .catch(() => {})
  }
}

async function openStorage(page: Page) {
  await openAccountSettings(page)
  await page.locator('[data-settings-section="general"]:visible').click()
  await page.locator('#row-user_offline:visible').click()
  return page.getByRole('dialog', { name: 'Offline storage' })
}

async function reopenOffline(page: Page, path: string) {
  const context = page.context()
  // Require the app's own registration. A fresh tab cannot retain the previous reader state.
  await page.waitForFunction(() => navigator.serviceWorker.controller?.state === 'activated')
  await page.close()
  await context.setOffline(true)
  const cold = await context.newPage()
  const response = await cold.goto(BASE + path, { waitUntil: 'commit' })
  assert(response?.fromServiceWorker(), 'The service worker did not serve the offline shell')
  assert.equal(await cold.evaluate(() => navigator.onLine), false)
  await cold.getByRole('heading', { name: 'Offline copies' }).waitFor({ timeout: 90_000 })
  await cold.getByRole('status').filter({ hasText: 'The instance is unavailable.' }).waitFor()
  return cold
}

const username = `offline${RUN}`
const user = await post('/auth/register', {
  username,
  password: PASSWORD,
  avatar_kind: 'identicon',
})
const server = await post('/servers', { name: `offline${RUN}` }, user.token)
const channel = server.channels.find((item: { kind: string }) => item.kind === 'text')
if (!channel) throw new Error('The fixture server has no text channel')
const path = `/s/${server.name}/${channel.id}/`
const title = `${server.name} · #${channel.name}`
const marker = `offline browser marker ${RUN}`
const expected = ['one', 'two', 'three'].map(suffix => `${marker} ${suffix}`)
for (const content of expected)
  await post(`/channels/${channel.id}/messages`, { content }, user.token)

const browser = await chromium.launch()
const context = await browser.newContext({ viewport: { width: 1280, height: 800 } })
context.setDefaultTimeout(30_000)
context.setDefaultNavigationTimeout(15_000)
const errors: Error[] = []
context.on('weberror', event => errors.push(event.error()))

try {
  const page = await context.newPage()
  await signIn(page, username, path)
  await page.getByText(`${marker} one`, { exact: true }).waitFor()

  const storage = await openStorage(page)
  await storage.getByRole('status').filter({ hasText: 'No downloads yet' }).waitFor()
  await storage.getByText('Browser storage', { exact: true }).click()
  await storage.getByText(/This site uses about/).waitFor()
  const persistence = storage.getByRole('button', { name: 'Request persistent storage' })
  if (await persistence.count()) {
    await persistence.click()
    await storage.getByText(/Persistent storage is on|did not grant persistent storage/).waitFor()
  }
  const keep = storage.getByRole('switch', { name: 'Keep recent text on this device' })
  if (!(await keep.isChecked())) await keep.click()
  await storage.getByText('Recent text, limits and backups', { exact: true }).waitFor()
  await storage.getByRole('radio', { name: 'This chat' }).click()
  const download = storage.getByRole('button', { name: 'Download this conversation', exact: true })
  await page.setViewportSize({ width: 320, height: 700 })
  await page.evaluate(() => document.documentElement.style.setProperty('--app-zoom', '2'))
  await storage.getByRole('radio', { name: 'Text only' }).click()
  const clipped = await storage.evaluate(dialog => {
    const box = dialog.getBoundingClientRect()
    return [...dialog.querySelectorAll<HTMLElement>('button, button .truncate, summary')]
      .filter(el => {
        if (!el.getClientRects().length) return false
        const rect = el.getBoundingClientRect()
        return (
          rect.left < box.left - 1 ||
          rect.right > box.right + 1 ||
          el.scrollWidth > el.clientWidth + 1
        )
      })
      .map(el => el.textContent)
  })
  assert.deepEqual(clipped, [])
  await page.evaluate(() => document.documentElement.style.removeProperty('--app-zoom'))
  await page.setViewportSize({ width: 1280, height: 800 })
  await storage.getByText(title, { exact: true }).waitFor()
  await storage.getByText(/Saves messages without files\./).waitFor()
  assert.equal(await download.isEnabled(), true)
  // Hold the actual request so even loopback downloads can be paused before the first page.
  const bulk = /\/api\/v1\/bulk\/[^/]+\/messages\?/
  const stalled = Promise.withResolvers<void>()
  await page.route(
    bulk,
    async route => {
      await stalled.promise
      await route.abort()
    },
    { times: 1 }
  )
  try {
    await Promise.all([page.waitForRequest(bulk), download.click()])
    await storage.getByRole('status').filter({ hasText: '1 active or queued' }).waitFor()
    await storage.getByRole('button', { name: /Downloading · 0 messages · 0 B/ }).waitFor()
    await storage.getByRole('button', { name: `Pause ${title}`, exact: true }).click()
    await storage.getByRole('button', { name: /Paused · 0 messages · 0 B/ }).waitFor()
  } finally {
    stalled.resolve()
  }
  await page.route(bulk, route => route.fulfill({ status: 500 }), { times: 1 })
  await storage.getByRole('button', { name: `Resume ${title}`, exact: true }).click()
  await storage.getByRole('button', { name: /Interrupted · 0 messages · 0 B/ }).waitFor()
  await storage.getByRole('button', { name: `Retry ${title}`, exact: true }).click()
  const available = /Available offline · 3 messages · [1-9]\d* (?:KB|B)/
  const copy = storage.getByRole('button', { name: available })
  await copy.waitFor({ timeout: 60_000 })
  await storage.getByRole('button', { name: 'Refresh this conversation' }).waitFor()
  await copy.click()
  await storage.getByRole('button', { name: 'Open copy' }).click()
  const reader = page.getByRole('dialog', { name: title, exact: true })
  await reader.getByText(`${marker} two`, { exact: true }).waitFor()
  await page.keyboard.press('Escape')
  await reader.waitFor({ state: 'hidden' })
  const cold = await reopenOffline(page, path)
  await cold.getByRole('button', { name: available }).waitFor()
  const search = cold.getByRole('textbox', { name: 'Search all downloaded conversations' })
  await search.fill(`${marker} unknown`)
  await cold
    .getByRole('status')
    .filter({ hasText: 'No matching downloaded messages or events.' })
    .waitFor()
  await search.fill(`${marker} two`)
  await cold.getByText(`${marker} two`, { exact: true }).click()
  await cold.getByRole('heading', { name: title, exact: true }).waitFor()
  const local = cold.getByRole('textbox', { name: 'Search this offline conversation' })
  assert.equal(await local.inputValue(), `${marker} two`)
  await cold.getByRole('article').getByText(`${marker} two`, { exact: true }).waitFor()
  assert.equal(await cold.getByRole('article').count(), 1)
  await local.clear()
  await cold.getByRole('article').getByText(`${marker} one`, { exact: true }).waitFor()
  assert.equal(await cold.getByRole('article').count(), 3)
  await context.setOffline(false)

  await cold.reload({ waitUntil: 'commit' })
  await cold.getByText(`${marker} two`, { exact: true }).waitFor()
  await cold.locator('textarea[data-composer]:visible').waitFor()
  const storageAgain = await openStorage(cold)
  const saved = storageAgain.getByRole('button', { name: available })
  await saved.click()
  const remove = storageAgain.getByRole('button', { name: 'Remove download', exact: true })
  const confirmation = cold.getByRole('dialog', { name: 'Remove offline download?' })
  await remove.click()
  await confirmation
    .getByText(/Original messages and automatically saved text stay intact\./)
    .waitFor()
  await confirmation.getByRole('button', { name: 'Cancel' }).click()
  await saved.waitFor()
  // Exercise the browser download path without a native file picker.
  await cold.evaluate(() => Reflect.deleteProperty(window, 'showSaveFilePicker'))
  const [archive] = await Promise.all([
    cold.waitForEvent('download'),
    storageAgain.getByRole('button', { name: 'Export text (ZIP)' }).click(),
  ])
  assert.equal(archive.suggestedFilename(), `rchat-offline-c-${channel.id}.zip`)
  assert.equal(await archive.failure(), null)
  const file = Bun.file(await archive.path())
  const read = blobReader(file)
  const entries = await readZip(read, file.size)
  const messages = entries.find(entry => entry.name.endsWith('.jsonl'))
  assert(messages)
  const chunks = await Array.fromAsync(entryChunks(read, messages))
  const lines = Buffer.concat(chunks).toString('utf8').trim().split('\n')
  assert.deepEqual(
    lines.map(line => JSON.parse(line).content),
    expected
  )
  await archive.delete()
  await remove.click()
  await confirmation.getByRole('button', { name: 'Remove download' }).click()
  await storageAgain.getByText('No downloads yet', { exact: true }).waitFor()
  assert.equal(await saved.count(), 0)
  assert.equal(
    await storageAgain.getByRole('switch', { name: 'Keep recent text on this device' }).isChecked(),
    true
  )
  const empty = await reopenOffline(cold, path)
  await empty
    .getByRole('status')
    .filter({ hasText: 'No conversations are available offline.' })
    .waitFor()
  assert.equal(await empty.getByText(`${marker} two`, { exact: true }).count(), 0)

  if (errors.length)
    throw new Error(`page errors:\n${errors.map(error => error.message).join('\n')}`)
  console.log('Offline browser checks passed.')
} finally {
  await context.close()
  await browser.close()
}
