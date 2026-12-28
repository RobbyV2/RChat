// bun scripts/protobuf_browser.ts http://127.0.0.1:PORT/ [--legacy]
// Run the current web build against a disposable instance with registration open,
// onboarding and proof of work off. Use --legacy with a pre-Protobuf gateway.
import assert from 'node:assert/strict'
import { fromBinary } from '@bufbuild/protobuf'
import { chromium, type Browser, type Page, type Response } from 'playwright-core'
import type { AuthResp, CreatedServer, Message } from '../apps/web/app/lib/api/gen'
import { ACCEPT, MEDIA_TYPE } from '../apps/web/app/lib/api/protobuf'
import { apiTail } from '../apps/web/app/lib/api_version'
import { ClientFrameSchema } from '../apps/web/app/lib/fed/gen/rchat/realtime/v1/client_pb'
import { ServerFrameSchema } from '../apps/web/app/lib/fed/gen/rchat/realtime/v1/server_pb'
import { WS_PROTOCOL } from '../apps/web/app/lib/ws_protobuf'
import { requestBody, responseBody } from './browser_api'

const site = new URL(process.argv[2])
assert(site.origin === 'http://127.0.0.1:' + site.port && site.href === site.origin + '/')
const legacy = process.argv.includes('--legacy')
const format = legacy ? 'application/json' : MEDIA_TYPE
const run = crypto.randomUUID().slice(0, 8)
const name = 'wire' + run

// Setup deliberately speaks plain JSON, including on the new gateway.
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
  assert.equal(response.headers.get('content-type')?.split(';')[0], 'application/json')
  return response.json() as Promise<T>
}

const register = (username: string) =>
  post<AuthResp>('/auth/register', {
    username,
    password: crypto.randomUUID(),
    avatar_kind: 'identicon',
  })
const alice = await register('alice' + run)
const bob = await register('bob' + run)
const server = await post<CreatedServer>('/servers', { name }, alice.token)
await post('/servers/' + name + '/join', {}, bob.token)
const channel = server.channels.find(c => c.kind === 'text')
assert(channel)
const path = '/channels/' + channel.id + '/messages'
const url = site.href + 's/' + name + '/' + channel.id + '/'
const greeting = await post<Message>(path, { content: 'Welcome ' + run }, alice.token)

async function until(what: string, done: () => boolean) {
  const deadline = Date.now() + 20_000
  while (!done()) {
    if (Date.now() > deadline) throw Error('Timed out waiting for ' + what)
    await new Promise(resolve => setTimeout(resolve, 50))
  }
}

// Inspect the browser's real upgrade headers and opcodes. Never retain frame
// bodies, credentials or HTTP headers in the diagnostic record.
type Socket = {
  offer?: string
  selected?: string
  status?: number
  sent: number
  auth?: boolean
  viewing?: boolean
  presence?: boolean
  messages: number[]
}

async function monitor(page: Page) {
  const sockets = new Map<string, Socket>()
  const cdp = await page.context().newCDPSession(page)
  await cdp.send('Network.enable')
  const header = (headers: Record<string, string>) =>
    Object.entries(headers).find(([k]) => k.toLowerCase() === 'sec-websocket-protocol')?.[1]
  cdp.on('Network.webSocketCreated', ({ requestId, url }) => {
    const target = new URL(url)
    if (apiTail(target.pathname) === '/ws' && !target.search)
      sockets.set(requestId, { sent: 0, messages: [] })
  })
  cdp.on('Network.webSocketWillSendHandshakeRequest', ({ requestId, request }) => {
    const socket = sockets.get(requestId)
    if (socket) socket.offer = header(request.headers)
  })
  cdp.on('Network.webSocketHandshakeResponseReceived', ({ requestId, response }) => {
    const socket = sockets.get(requestId)
    if (socket) {
      socket.selected = header(response.headers)
      socket.status = response.status
    }
  })
  const opcode = legacy ? 1 : 2
  cdp.on('Network.webSocketFrameSent', ({ requestId, response: frame }) => {
    const socket = sockets.get(requestId)
    if (!socket) return
    socket.sent++
    if (frame.opcode !== opcode) return
    const json = legacy && JSON.parse(frame.payloadData)
    const cmd = legacy
      ? { case: json.type, value: json }
      : fromBinary(ClientFrameSchema, Buffer.from(frame.payloadData, 'base64')).command
    if (socket.sent === 1) socket.auth = cmd.case === 'auth' && !!cmd.value.token
    if (cmd.case === 'viewing' && cmd.value.server === name) socket.viewing = true
  })
  cdp.on('Network.webSocketFrameReceived', ({ requestId, response: frame }) => {
    const socket = sockets.get(requestId)
    if (!socket || frame.opcode !== opcode) return
    const json = legacy && JSON.parse(frame.payloadData)
    const event = legacy
      ? { case: json.type, value: json }
      : fromBinary(ServerFrameSchema, Buffer.from(frame.payloadData, 'base64')).event
    if (
      event.case === (legacy ? 'presence_snapshot' : 'presenceSnapshot') &&
      event.value.server === name
    )
      socket.presence = true
    if (event.case === 'message') socket.messages.push(Number(event.value.message?.id))
  })
  // Keep a handle to close the actual connection without navigating or
  // replacing either endpoint. All sends and receives remain native.
  await page.addInitScript(() => {
    window.WebSocket = class extends WebSocket {
      constructor(...args: ConstructorParameters<typeof WebSocket>) {
        super(...args)
        if (/\/api\/(v1\/)?ws$/.test(this.url))
          window.addEventListener('disconnect-main', () => this.close(), { once: true })
      }
    }
  })
  return async (reconnect = false) => {
    const count = sockets.size
    if (reconnect) await page.evaluate(() => window.dispatchEvent(new Event('disconnect-main')))
    const latest = () => Array.from(sockets.values()).at(-1)
    await until(
      'the main socket to restore viewing and receive presence',
      () => !!((!reconnect || sockets.size > count) && latest()?.viewing && latest()?.presence)
    )
    const socket = latest()!
    assert.equal(socket.status, 101)
    assert.equal(socket.offer, legacy ? undefined : WS_PROTOCOL)
    assert.equal(socket.selected, legacy ? undefined : WS_PROTOCOL)
    assert.equal(socket.auth, true, 'The first frame must be an authenticated command')
    if (legacy && !reconnect) {
      const first = Array.from(sockets.values())[0]
      assert.equal(first.offer, WS_PROTOCOL)
      assert.equal(first.sent, 0, 'A failed handshake must not send credentials')
    }
    return socket
  }
}

const messages = (method: string) => (response: Response) =>
  response.request().method() === method && apiTail(new URL(response.url()).pathname) === path

function checkFormat(response: Response) {
  assert(response.ok(), 'Channel messages returned HTTP ' + response.status())
  assert.equal(response.request().headers().accept, ACCEPT)
  assert.equal(response.headers()['content-type'].split(';')[0], format)
}

// Both isolated profiles share the loopback address. Pace their initial reads
// under the stock 10 requests/s limit, including catch-up during reconnect.
let nextRead = 0
async function open(browser: Browser, token: string) {
  const page = await browser.newPage({
    serviceWorkers: 'block',
    storageState: {
      cookies: [],
      origins: [{ origin: site.origin, localStorage: [{ name: 'rchat_token', value: token }] }],
    },
  })
  page.setDefaultTimeout(20_000)
  const errors: string[] = []
  page.on('pageerror', e => errors.push(e.name))
  await page.route('**/*', async route => {
    const target = new URL(route.request().url())
    if (target.origin !== site.origin) return route.abort()
    if (route.request().method() === 'GET' && apiTail(target.pathname)) {
      const now = Date.now()
      const due = Math.max(now, nextRead)
      nextRead = due + 110
      if (due > now) await new Promise(resolve => setTimeout(resolve, due - now))
    }
    await route.continue()
  })
  const connected = await monitor(page)
  const [history] = await Promise.all([
    page.waitForResponse(messages('GET')),
    page.goto(url, { waitUntil: 'domcontentloaded' }),
  ])
  checkFormat(history)
  // The app itself must decode and render the seeded history.
  await page.getByText(greeting.content, { exact: true }).first().waitFor()
  const editor = page.locator('textarea[data-composer="hosted"]:visible').first()
  await editor.waitFor()
  return { page, editor, connected, socket: await connected(), errors }
}

type Client = Awaited<ReturnType<typeof open>>
async function send(from: Client, to: Client, content: string) {
  await from.editor.fill(content)
  const [response] = await Promise.all([
    from.page.waitForResponse(messages('POST')),
    from.editor.press('Enter'),
  ])
  const request = response.request()
  checkFormat(response)
  assert.equal(request.headers()['content-type'].split(';')[0], format)
  const sent = requestBody<{ content: string }>(request)
  assert.equal(sent.content, content)
  const saved = await responseBody<Message>(response)
  assert.equal(saved.content, content)
  await until('the message event on the other socket', () => to.socket.messages.includes(saved.id))
  await to.page
    .locator('[data-mid="' + saved.id + '"]')
    .getByText(content, { exact: true })
    .waitFor()
}

const browser = await chromium.launch()
try {
  const first = await open(browser, alice.token)
  const second = await open(browser, bob.token)
  await send(first, second, 'Hello from Montréal ' + run)
  first.socket = await first.connected(true)
  await send(second, first, 'Back online ' + run)
  assert.deepEqual([...first.errors, ...second.errors], [])
  console.log(
    'PASS',
    legacy ? 'legacy JSON fallback' : 'Protobuf',
    'REST, sockets, reconnect and chat'
  )
} finally {
  await browser.close()
}
