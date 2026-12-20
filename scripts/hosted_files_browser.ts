// Run against a scratch instance with FEATURE_POW=off. Creates three accounts and shares real
// hosted DM attachments through the running gateway and PeerJS broker.
// cargo build -p rchat-p2p-native --example hosted_file
// cargo build -p rchat-client --features p2p --example peer_file
// bun scripts/hosted_files_browser.ts http://127.0.0.1:3000 [path to hosted_file] [path to peer_file]
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { mkdtemp, readFile, rm } from 'node:fs/promises'
import { networkInterfaces, tmpdir } from 'node:os'
import { join } from 'node:path'
import { createInterface } from 'node:readline'
import { chromium, firefox, type Browser, type Page } from 'playwright-core'
import type { hosted } from '../apps/web/app/lib/__tests__/browser/hosted_files'

declare global {
  interface Window {
    hosted: typeof hosted
  }
}
const base = new URL(process.argv[2]).origin
const clientBinary = process.argv[4]
const binary = process.argv[3] ?? 'target/debug/examples/hosted_file'
const ip =
  Object.values(networkInterfaces())
    .flat()
    .find(i => i?.family === 'IPv4' && !i.internal)?.address ?? '127.0.0.1'
const bundle = await Bun.build({
  entrypoints: ['apps/web/app/lib/__tests__/browser/hosted_files.ts'],
  target: 'browser',
  define: { 'process.env.NODE_ENV': '"production"', 'process.env': '{}' },
})
if (!bundle.success) throw new AggregateError(bundle.logs, 'Cannot build hosted fixture')
const script = await bundle.outputs[0].text()
const suffix = String(Date.now()).slice(-9)

async function api(path: string, body: object, token?: string) {
  const res = await fetch(base + '/api/v1/' + path, {
    method: 'POST',
    headers: {
      'Content-Type': 'application/json',
      ...(token ? { Authorization: 'Bearer ' + token } : {}),
    },
    body: JSON.stringify(body),
  })
  if (!res.ok) throw new Error(path + ' ' + res.status + ' ' + (await res.text()).slice(0, 160))
  return res.json()
}
async function account(name: string) {
  const username = name + suffix
  const { token } = await api('auth/register', {
    username,
    password: 'scratch-test-password-9',
    avatar_kind: 'identicon',
  })
  return { username, token }
}
async function open(browser: Browser, user: Awaited<ReturnType<typeof account>>) {
  const page = await browser.newPage({ serviceWorkers: 'block' })
  page.on('pageerror', error => console.error('Browser error', error.message))
  await page.route(base + '/attachment-test.js', route =>
    route.fulfill({ contentType: 'application/javascript', body: script })
  )
  await page.route(base + '/wasm/*', route =>
    route.fulfill({ path: 'apps/web/public' + new URL(route.request().url()).pathname })
  )
  // Start on an actual response from the instance so the browser knows
  // the document and gateway are both served by the same local network.
  await page.goto(base + '/api/v1/health')
  await page.setContent('<!doctype html><script type="module" src="/attachment-test.js"></script>')
  await page.evaluate(u => window.hosted.open(u), user)
  return page
}

type Attachment = Awaited<ReturnType<typeof hosted.post>>
async function native(
  page: Page,
  message: Attachment,
  dir: string,
  seed: number,
  recipient: string
) {
  const path = join(dir, 'result-' + seed)
  const child = spawn(binary, [base, ip, path], {
    stdio: ['pipe', 'pipe', 'inherit'],
    timeout: 60000,
  })
  const exited = new Promise<number | null>((resolve, reject) => {
    child.on('error', reject)
    child.on('exit', resolve)
  })
  const lines = createInterface({ input: child.stdout })
  try {
    child.stdin.write(JSON.stringify(message) + '\n')
    const first = await lines[Symbol.asyncIterator]().next()
    assert(!first.done)
    const grant = await page.evaluate(line => window.hosted.source(line), first.value)
    assert.equal(grant.message_id, message.id)
    assert(grant.token)
    child.stdin.end(JSON.stringify(grant) + '\n')
    assert.equal(await exited, 0)
    const expected = Buffer.from(
      Uint8Array.from({ length: message.media!.size! }, (_, n) => (seed + n * 17) % 251)
    )
    assert.deepEqual(await readFile(path), expected)
    if (clientBinary) {
      const output = path + '-client'
      const client = spawn(clientBinary, [base, ip, output], {
        stdio: ['pipe', 'ignore', 'inherit'],
        timeout: 60000,
      })
      const ended = new Promise<number | null>((resolve, reject) => {
        client.on('error', reject)
        client.on('exit', resolve)
      })
      client.stdin.end(JSON.stringify([recipient, dm, message.id]))
      assert.equal(await ended, 0)
      assert.deepEqual(await readFile(output), expected)
    }
  } finally {
    if (child.exitCode === null) child.kill()
    await exited
  }
}

await account('site')
const a = await account('alice')
const b = await account('bob')
const { id: dm } = await api('dms', { username: b.username }, a.token)
const root = await mkdtemp(join(tmpdir(), 'rchat-hosted-'))
const browsers: Browser[] = []
try {
  const chrome = await chromium.launch()
  browsers.push(chrome)
  const fox = await firefox.launch()
  browsers.push(fox)
  const alice = await open(chrome, a)
  const bob = await open(fox, b)
  const transfer = async (sender: Page, receiver: Page, seed: number) => {
    const size = 9 * 1024 * 1024 + 123
    const sent = await sender.evaluate(args => window.hosted.post(args), { dm, seed, size })
    const message = await receiver.evaluate(args => window.hosted.attachment(args), {
      dm,
      id: sent.id,
    })
    assert.equal(message.media?.kind, 'p2p')
    assert.equal(message.media.sha256, sent.media?.sha256)
    assert.equal(message.media.size, size)
    const got = await receiver.evaluate(m => window.hosted.receive(m), message)
    assert.deepEqual(got, { verified: true, size, sha256: message.media?.sha256 })
    console.log(
      'Verified hosted DM attachment in',
      receiver.context().browser()?.browserType().name()
    )
    await native(receiver, message, root, seed, receiver === alice ? a.token : b.token)
  }
  await transfer(alice, bob, 14)
  await transfer(bob, alice, 25)
} finally {
  await Promise.all(browsers.map(browser => browser.close()))
  await rm(root, { recursive: true, force: true })
}
