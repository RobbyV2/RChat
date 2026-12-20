// Against a scratch full-mode instance with registration open, FEATURE_POW=off,
// FEATURE_ONBOARDING=off and PeerJS enabled. Give the server PORT=5796 and
// SERVER_PORT=5797. Run the candidate Next frontend on port 5799 and the release as follows.
//
// docker run --rm -p 127.0.0.1:5798:3000 -e HOSTNAME=0.0.0.0 -e PORT=3000 \
//   --entrypoint bun ghcr.io/robbyv2/rchat:0.4.0 server.js
// PORT=5796 BASE=http://127.0.0.1:5797 OLD_WEB=http://127.0.0.1:5798 \
//   NEW_WEB=http://127.0.0.1:5799 bun scripts/rig/p2p_upgrade.ts
// Set BROWSER=webkit for a separate WebKit run, or chromium or firefox for one engine.
//
// Only the first browser launch uses the released frontend. The instance,
// origin and on-disk profiles stay the same. No export or storage injection.
import assert from 'node:assert/strict'
import { mkdtemp, readFile, rm } from 'node:fs/promises'
import { createServer, request } from 'node:http'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import {
  chromium,
  firefox,
  webkit,
  type BrowserType,
  type Page,
  type BrowserContext,
  type Locator,
} from 'playwright-core'

const base = new URL(process.env.BASE!).origin
const old = new URL(process.env.OLD_WEB!)
const candidate = new URL(process.env.NEW_WEB!)
const port = Number(process.env.PORT)
assert(
  Number.isSafeInteger(port) && port > 0 && port < 65536,
  'Set PORT to the server frontend port'
)
for (const url of [new URL(base), old, candidate]) {
  assert.equal(url.hostname, '127.0.0.1', 'Only run this against a local scratch instance')
  assert.equal(url.protocol, 'http:')
  assert.notEqual(Number(url.port), port)
}
assert.equal(new Set([base, old.origin, candidate.origin]).size, 3)

// Keep browser security checks and the instance's API, signalling and WebSocket
// routes intact by switching only the upstream of the ordinary frontend proxy.
let upstream = old
const web = createServer((req, res) => {
  const out = request(
    {
      hostname: upstream.hostname,
      port: upstream.port,
      path: req.url,
      method: req.method,
      headers: { ...req.headers, host: upstream.host },
    },
    answer => {
      res.writeHead(answer.statusCode!, { ...answer.headers, 'cache-control': 'no-store' })
      answer.pipe(res)
    }
  )
  out.on('error', () => {
    if (!res.headersSent) res.writeHead(502)
    res.end()
  })
  req.pipe(out)
})
const password = 'correct-horse-battery-9'
const dm = '[data-p2p-dm]:visible'
const room = '[data-p2p-channel-pane]:visible'
const attachment = Buffer.alloc(3 * 1024 * 1024, 67)
const name = 'paper.bin'

async function register(username: string) {
  const res = await fetch(base + '/api/v1/auth/register', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ username, password, avatar_kind: 'identicon' }),
  })
  assert(res.ok, 'Registration failed with HTTP ' + res.status)
}

async function openP2p(p: Page, ready: Locator) {
  const rail = p.locator('[aria-label="Peer-to-peer"]:visible').first()
  await rail.waitFor()
  for (let i = 0; i < 60; i++) {
    if (await ready.count()) return
    if ((await rail.getAttribute('aria-pressed')) !== 'true') await rail.click()
    await p.waitForTimeout(500)
  }
  throw new Error('Peer-to-peer did not open for ' + ready)
}

async function create(p: Page, user: string, identity: string) {
  await p.goto(base + '/login/')
  const username = p.getByRole('textbox', { name: 'Username' })
  await username.fill(user)
  await p.getByLabel('Password', { exact: true }).fill(password)
  await p.locator('form button[type=submit]').last().click()
  const off = p.getByRole('button', { name: 'Turn on P2P' })
  await openP2p(p, off)
  await off.first().click()
  await p.getByRole('button', { name: 'I trust this app' }).click()
  await p.getByRole('textbox', { name: 'Identity name' }).fill(identity)
  await p.getByRole('button', { name: 'Continue', exact: true }).click()
  await p.getByRole('button', { name: 'Create without a recovery phrase' }).click()
  await openP2p(p, p.locator('[data-p2p-status="online"]'))
}

async function connect(a: Page, b: Page) {
  await b.getByRole('button', { name: 'Show my code' }).first().click()
  const card = await b.locator('textarea[data-p2p-card]').inputValue()
  await b.keyboard.press('Escape')
  await a.getByRole('button', { name: 'Add contact' }).first().click()
  await a.getByRole('textbox', { name: 'Contact code' }).fill(card)
  await a.getByRole('button', { name: 'Send request' }).click()
  const requests = b.locator('section[aria-label="Message requests"]')
  await requests.getByRole('button', { name: 'Accept' }).first().click()
  await a.locator('[data-presence="online"]').first().waitFor()
}

async function conversation(p: Page, contact: string) {
  if (await p.getByRole('dialog', { name: 'P2P contact' }).isVisible())
    await p.keyboard.press('Escape')
  const row = p.locator('button[data-contact]:visible', { hasText: contact }).first()
  await openP2p(p, row)
  await row.click()
  await p.locator(dm).first().waitFor()
}

async function post(p: Page, pane: string, body: string) {
  const field = p.locator(pane + ' textarea[data-composer="p2p"]:visible').first()
  await field.fill(body)
  await field.press('Enter')
  await sees(p, pane, body)
}

async function sees(p: Page, pane: string, body: string) {
  await p.locator(pane).getByText(body, { exact: true }).first().waitFor()
}

async function save(p: Page) {
  const row = p.locator('[data-p2p-file]', { hasText: name }).first()
  const [file] = await Promise.all([
    p.waitForEvent('download'),
    row.getByRole('button', { name: /^Save/ }).first().click(),
  ])
  assert((await readFile(await file.path())).equals(attachment), 'Saved file contents differ')
  await file.delete()
}

// The same UI also works when the page falls back to a local resolver.
// Observe the transferred reply port to prove this browser used the worker.
async function serverCommands(page: Page, tile: Locator) {
  const observer = await page.evaluateHandle(() => {
    const Channel = window.MessageChannel
    const post = Worker.prototype.postMessage
    const methods = new WeakMap<MessagePort, string>()
    const replies: string[] = []
    window.MessageChannel = class extends Channel {
      constructor() {
        super()
        this.port1.addEventListener('message', ({ data }) => {
          const method = methods.get(this.port2)
          if (!method) return
          if (method === 'serverRole.create' && data?.name === 'Gardeners') {
            replies.push('serverRole.create:content')
            return
          }
          const writes = Array.isArray(data?.Ok) ? data.Ok : [data?.Ok]
          replies.push(
            method + ':' + writes.map((write?: { kind: string }) => write?.kind).join(',')
          )
        })
      }
    }
    Worker.prototype.postMessage = function (msg, transfer) {
      if (msg?.commandPort) methods.set(msg.commandPort, msg.method + '.' + msg.request.op)
      Reflect.apply(post, this, [msg, transfer])
    }
    return {
      replies,
      restore() {
        window.MessageChannel = Channel
        Worker.prototype.postMessage = post
      },
    }
  })
  const channel = async (label: string, name: string) => {
    await page.getByRole('button', { name: label, exact: true }).first().click()
    const field = page.getByRole('textbox', { name: 'New channel name' })
    await field.fill(name)
    await field.press('Enter')
    await page
      .locator('[data-p2p-channel="' + name + '"]')
      .first()
      .waitFor()
  }
  try {
    await channel('Create channel', 'guestbook')
    await page.getByRole('button', { name: 'Create category', exact: true }).click()
    const folder = page
      .getByRole('textbox', { name: 'Category name' })
      .or(page.getByPlaceholder('Category name'))
      .or(page.getByRole('dialog').getByRole('textbox'))
      .first()
    await folder.fill('House')
    await folder.press('Enter')
    await channel('Create channel in House', 'garden')
    // Roles reply twice. The worker keeps the draft until the signing lock is held.
    await tile.click({ button: 'right' })
    await page.getByText('Server Settings', { exact: true }).first().click()
    await page.locator('[data-settings-section=roles]:visible').first().click()
    const field = page.getByRole('textbox', { name: 'New role name' })
    await field.fill('Gardeners')
    await field.press('Enter')
    await page.locator('[data-role=Gardeners]:visible').first().waitFor()
    await page.keyboard.press('Escape')
    assert.deepEqual(await observer.evaluate(s => s.replies), [
      'serverCommand.addChannel:channel',
      'serverLayout.createCategory:category',
      'serverPermissions.create:channel,chcat',
      'serverRole.create:role_create',
      'serverRole.create:content',
    ])
  } finally {
    await observer.evaluate(s => s.restore())
    await observer.dispose()
  }
}

// A second tab can have its own selection. Follow the holder's pages
// without creating a second node for this identity.
async function reader(holder: Page, peer: Page) {
  const next = await holder.context().newPage()
  try {
    // Count opens and identity reads without observing any stored data.
    // The holder serves encrypted history and file status in this profile.
    await next.addInitScript(() => {
      const seen = { snapshots: 0, self: 0, opens: 0 }
      Object.assign(window, { readerChecks: seen })
      const open = IDBFactory.prototype.open
      IDBFactory.prototype.open = function (name, version) {
        if (name.startsWith('rchat-p2p:')) seen.opens++
        return open.call(this, name, version)
      }
      const get = IDBObjectStore.prototype.get
      IDBObjectStore.prototype.get = function (key) {
        if (this.name === 'self' && this.transaction.db.name.startsWith('rchat-p2p:')) seen.self++
        return get.call(this, key)
      }
      const post = BroadcastChannel.prototype.postMessage
      BroadcastChannel.prototype.postMessage = function (message) {
        if (message?.ask === 'snapshot') seen.snapshots++
        post.call(this, message)
      }
    })
    await next.goto(base + '/')
    await openP2p(next, next.locator('[data-p2p-use-here]'))
    const observe = await next.evaluateHandle(() => {
      const pending = new Map<string, string>()
      const seen = { pages: 0, inbox: false, preview: false, file: false }
      const original = BroadcastChannel.prototype.postMessage
      const attached = new WeakSet<BroadcastChannel>()
      BroadcastChannel.prototype.postMessage = function (m) {
        if (m?.ask === 'page' && m.query?.kind) {
          pending.set(m.id, m.query.kind)
          if (!attached.has(this)) {
            attached.add(this)
            this.addEventListener('message', ({ data }) => {
              const page = data?.page
              if (!page?.page) return
              const kind = pending.get(page.id)
              pending.delete(page.id)
              if (kind === 'chat') seen.pages++
              if (
                kind === 'file' &&
                page.page.done &&
                page.page.size === 3 * 1024 * 1024 &&
                !('file' in page.page) &&
                !('pic' in page.page)
              )
                seen.file = true
              if (
                kind === 'inbox' &&
                page.page.list?.some((p: { kind: string }) => p.kind === 'mention')
              )
                seen.inbox = true
              if (
                kind === 'previews' &&
                page.page.some(
                  (p?: { content: string }) => p?.content === '@Ann live reader message'
                )
              )
                seen.preview = true
            })
          }
        }
        original.call(this, m)
      }
      return seen
    })
    await conversation(next, 'Ben')
    await sees(next, dm, 'New sealed message')
    const opened = await observe.evaluate(s => s.pages)
    assert(opened > 0, 'The second tab did not open a page from the holder')
    const field = peer.locator(dm + ' textarea[data-composer="p2p"]:visible').first()
    await field.fill('@Ann live reader message')
    await field.press('Enter')
    await peer.locator(dm).getByText('live reader message').first().waitFor()
    await next.locator(dm).getByText('live reader message').first().waitFor()
    assert(
      (await observe.evaluate(s => s.pages)) > opened,
      'The reader did not request a fresh page'
    )
    await next.locator('[data-inbox-button]:visible').first().click()
    const inbox = next.getByRole('dialog', { name: 'Inbox', exact: true })
    await inbox.getByRole('tab', { name: 'All', exact: true }).click()
    await inbox.getByText('live reader message').first().waitFor()
    assert(
      await observe.evaluate(s => s.inbox && s.preview),
      'The holder did not supply the mention and its preview'
    )
    await inbox.getByRole('button', { name: 'Close inbox' }).click()
    const checks = await next.evaluate(
      () =>
        (window as Window & { readerChecks?: { snapshots: number; self: number; opens: number } })
          .readerChecks
    )
    assert(checks && checks.snapshots > 0, 'The reader did not request a public snapshot')
    assert.equal(checks.self, 0, 'The reader accessed the local signing record')
    assert.equal(checks.opens, 0, 'The reader opened the local P2P database')
    assert(await observe.evaluate(s => s.file), 'The holder did not supply the stored file status')
    await next.locator('[data-p2p-use-here]:visible').first().click()
    await openP2p(holder, holder.locator('[data-p2p-use-here]'))
    await conversation(next, 'Ben')
    await post(next, dm, 'After handoff')
    await sees(peer, dm, 'After handoff')
    await conversation(holder, 'Ben')
    await sees(holder, dm, 'After handoff')
  } finally {
    await next.close()
  }
}

async function stored(p: Page) {
  return p.evaluate(async () => {
    const names = (await indexedDB.databases()).filter(d => d.name?.startsWith('rchat-p2p:'))
    if (names.length !== 1) throw new Error('Expected exactly one P2P store, got ' + names.length)
    function read<T>(req: IDBRequest<T>) {
      return new Promise<T>((resolve, reject) => {
        req.onsuccess = () => resolve(req.result)
        req.onerror = () => reject(req.error)
      })
    }
    const db = await read(indexedDB.open(names[0].name!))
    try {
      const tx = db.transaction(['self', 'contacts', 'events', 'rooms'])
      const [identity, contacts, events, rooms] = await Promise.all([
        read(tx.objectStore('self').get('me')),
        read(tx.objectStore('contacts').getAllKeys()),
        read(tx.objectStore('events').getAll()),
        read(tx.objectStore('rooms').getAllKeys()),
      ])
      return {
        name: db.name,
        version: db.version,
        identity: Array.from(identity.ik.pk as Uint8Array),
        device: Array.from(identity.dk.pk as Uint8Array),
        contacts,
        rooms,
        events: events.map(e => e.id as string),
        channel: events.filter(e => e.type === 'msg' && e.chan).map(e => e.id as string),
        sealed: events
          .filter(e => e.type === 'msg' && !e.chan && ArrayBuffer.isView(e.wire))
          .map(e => e.id as string),
      }
    } finally {
      db.close()
    }
  })
}

type Stored = Awaited<ReturnType<typeof stored>>

// A sent row first appears optimistically. Wait for the signed event to
// commit before closing its profile or comparing the durable snapshots.
async function channelStored(p: Page, count: number) {
  for (let i = 0; i < 80; i++) {
    const state = await stored(p)
    if (state.channel.length >= count) return state
    await p.waitForTimeout(250)
  }
  throw new Error('The channel post did not reach IndexedDB')
}

function preserved(before: Stored, after: Stored) {
  assert.equal(after.name, before.name)
  assert(after.version >= before.version)
  for (const field of ['identity', 'device', 'contacts', 'rooms'] as const)
    assert.deepEqual(after[field], before[field], field + ' changed')
  for (const field of ['events', 'sealed', 'channel'] as const)
    assert(
      before[field].every(id => after[field].includes(id)),
      field + ' lost records'
    )
}

async function run(engine: BrowserType) {
  const root = await mkdtemp(join(tmpdir(), 'rchat-upgrade-'))
  const contexts = new Set<BrowserContext>()
  const loadedCore = new WeakSet<Page>()
  const errors: string[] = []
  const log = (text: string) => console.log(engine.name(), text)
  const suffix = Date.now().toString().slice(-9)
  const title = 'Garden' + suffix
  const pane = (p: Page) =>
    p.locator('[data-p2p-server][aria-label*="' + title + '"]:visible').first()
  const open = async (user: string) => {
    const context = await engine.launchPersistentContext(join(root, user), {
      executablePath: engine === webkit ? process.env.WEBKIT_BIN : undefined,
      viewport: { width: 1280, height: 800 },
      serviceWorkers: 'block',
    })
    contexts.add(context)
    context.on('close', () => contexts.delete(context))
    context.on('weberror', e => errors.push(e.error().message))
    const page = context.pages()[0] ?? (await context.newPage())
    page.on('response', r => {
      if (r.ok() && r.url().includes('/wasm/rchat_p2p_wasm')) loadedCore.add(page)
    })
    page.setDefaultTimeout(30_000)
    const dismiss = page.getByRole('button', { name: 'Dismiss', exact: true }).first()
    await page.addLocatorHandler(dismiss, () => dismiss.click())
    return page
  }
  const close = async () => {
    await Promise.all(Array.from(contexts, context => context.close()))
  }
  try {
    const alice = 'ann' + suffix
    const bob = 'ben' + suffix
    await register(alice)
    await register(bob)
    upstream = old
    let a = await open(alice)
    let b = await open(bob)
    await create(a, alice, 'Ann')
    await create(b, bob, 'Ben')
    assert.equal(new URL(a.url()).origin, base)
    assert(
      !loadedCore.has(a) && !loadedCore.has(b),
      'The previous build already used the candidate module'
    )
    log('two identities online on the previous build')
    await connect(a, b)
    log('contact request accepted')
    await conversation(a, 'Ben')
    await conversation(b, 'Ann')
    await post(a, dm, 'Plain message')
    await sees(b, dm, 'Plain message')
    log('plaintext delivered')
    await a
      .locator('button[data-contact]:visible', { hasText: 'Ben' })
      .first()
      .click({ button: 'right' })
    await a.getByText('Encrypt stored messages', { exact: true }).first().click()
    await b.locator('[aria-label="Stored encrypted"], [title="Stored encrypted"]').first().waitFor()
    await a.keyboard.press('Escape')
    log('encryption enabled')
    await b
      .locator(dm + ' input[type=file]')
      .first()
      .setInputFiles({
        name,
        mimeType: 'application/octet-stream',
        buffer: attachment,
      })
    await b
      .locator('[data-pending-file]:visible', { hasText: name })
      .filter({ hasNotText: 'Preparing' })
      .first()
      .waitFor()
    await post(b, dm, 'Sealed message')
    await sees(a, dm, 'Sealed message')
    const file = a.locator('[data-p2p-file]', { hasText: name }).first()
    await file.waitFor()
    const get = file.getByRole('button', { name: /^Download/ }).first()
    if (await get.isVisible()) await get.click()
    await save(a)
    log('downloaded file matches the original')
    await a.locator('[aria-label="Create or join a P2P server"]:visible').first().click()
    await a.getByRole('textbox', { name: 'Server name' }).fill(title)
    await a.getByRole('dialog').getByRole('button', { name: 'Create', exact: true }).click()
    await post(a, room, 'Stored channel message')
    let original = await channelStored(a, 1)
    let other = await stored(b)
    assert.equal(original.identity.length, 32)
    assert.equal(original.device.length, 32)
    assert.equal(original.contacts.length, 1)
    assert.equal(original.rooms.length, 2)
    assert.equal(original.channel.length, 1)
    assert(original.sealed.length && other.sealed.length)
    log('0.4.0 stored a contact, plaintext and sealed DMs, a 3 MiB file and a private channel')
    await close()
    upstream = candidate
    for (const stage of ['upgrade', 'restart']) {
      a = await open(alice)
      await a.goto(base + '/')
      await openP2p(a, a.locator('[data-p2p-status="online"]'))
      assert.equal(new URL(a.url()).origin, base)
      assert(loadedCore.has(a), 'The candidate P2P module did not load')
      // The other profile is closed. These messages cannot be fetched from its node.
      await conversation(a, 'Ben')
      await sees(a, dm, 'Plain message')
      await sees(a, dm, 'Sealed message')
      await save(a)
      if (stage === 'restart') {
        await sees(a, dm, 'New sealed message')
        await sees(a, dm, 'Received upgrade')
      }
      await pane(a).click()
      await sees(a, room, 'Stored channel message')
      if (stage === 'restart') await sees(a, room, 'New channel message')
      const record = await stored(a)
      preserved(original, record)
      log(
        stage +
          ' reopened the original profile alone, schema ' +
          record.version +
          ', events ' +
          record.events.length +
          ', sealed ' +
          record.sealed.length
      )
      if (stage === 'upgrade') {
        await post(a, room, 'New channel message')
        await channelStored(a, 2)
      } else {
        await serverCommands(a, pane(a))
        log(
          'the worker planned channels, a category and a role and returned the signing-time role contents'
        )
      }
      b = await open(bob)
      await b.goto(base + '/')
      await openP2p(b, b.locator('[data-p2p-status="online"]'))
      assert(loadedCore.has(b), 'The second profile did not load the candidate P2P module')
      await conversation(b, 'Ann')
      await sees(b, dm, 'Plain message')
      await sees(b, dm, 'Sealed message')
      const peerRecord = await stored(b)
      preserved(other, peerRecord)
      await conversation(a, 'Ben')
      const body = stage === 'upgrade' ? 'New sealed message' : 'After restart'
      await post(a, dm, body)
      await sees(b, dm, body)
      await post(b, dm, 'Received ' + stage)
      await sees(a, dm, 'Received ' + stage)
      if (stage === 'restart') {
        await reader(a, b)
        log(
          'a follower read the restored conversation and a live mention in Inbox, then took over the identity'
        )
      }
      const written = await stored(a)
      preserved(record, written)
      assert(written.sealed.length >= record.sealed.length + 2)
      original = written
      other = await stored(b)
      preserved(peerRecord, other)
      assert(other.sealed.length >= peerRecord.sealed.length + 2)
      await close()
      assert.deepEqual(errors, [])
      log(stage + ' persisted new sealed writes and exchanged DMs both ways')
    }
  } finally {
    await close()
    await rm(root, { recursive: true, force: true })
  }
}

const browsers = [chromium, firefox, webkit].filter(engine =>
  process.env.BROWSER ? process.env.BROWSER === engine.name() : engine !== webkit
)
assert(browsers.length, 'BROWSER must be chromium, firefox or webkit')
await new Promise<void>((resolve, reject) => {
  web.once('error', reject)
  web.listen(port, '127.0.0.1', resolve)
})
try {
  for (const engine of browsers) await run(engine)
} finally {
  web.close()
}
