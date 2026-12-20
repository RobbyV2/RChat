// cargo build -p rchat-p2p-native --example signaling_peer
// bun scripts/p2p_native_peerjs.ts <instance URL> [path to signaling_peer]
// The instance serves its usual challenge and PeerJS socket. Neither client
// receives an SDP or a candidate from this script.
import { spawn } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { networkInterfaces } from 'node:os'
import { createInterface } from 'node:readline'
import type { DataConnection, Peer } from 'peerjs'
import { chromium, firefox, type Page } from 'playwright-core'

const instance = new URL(process.argv[2]).origin
const binary = process.argv[3] ?? 'target/debug/examples/signaling_peer'
const address =
  Object.values(networkInterfaces())
    .flat()
    .find(iface => iface?.family === 'IPv4' && !iface.internal)?.address ?? '127.0.0.1'

type TestWindow = Window & {
  Peer: typeof Peer
  dial: (id: string) => void
  received: Promise<void>
}

async function check(page: Page, label: string, caller: boolean) {
  const id = 'web-' + randomUUID()
  await page.addScriptTag({ path: 'node_modules/peerjs/dist/peerjs.min.js' })
  await page.evaluate(
    async ({ instance, id, label }) => {
      const test = window as unknown as TestWindow
      const url = new URL(instance)
      const secure = url.protocol === 'https:'
      const peer = new test.Peer(id, {
        host: url.hostname,
        port: Number(url.port || (secure ? 443 : 80)),
        secure,
        path: '/peerjs/',
        config: { iceServers: [] },
      })
      await new Promise<void>((resolve, reject) => {
        const timer = setTimeout(() => reject(new Error('PeerJS registration timeout')), 8000)
        peer.on('open', () => {
          clearTimeout(timer)
          resolve()
        })
        peer.on('error', reject)
      })
      test.received = new Promise((resolve, reject) => {
        const timer = setTimeout(() => reject(new Error('PeerJS data timeout')), 22000)
        function listen(connection: DataConnection) {
          if (
            connection.label !== label ||
            connection.serialization !== 'raw' ||
            !connection.reliable
          ) {
            reject(new Error('Invalid PeerJS channel'))
            return
          }
          connection.on('error', reject)
          connection.on('open', () => {
            void connection.send(Uint8Array.from({ length: 16384 }, (_, i) => i & 255).buffer)
          })
          connection.on('data', payload => {
            const bytes = new Uint8Array(payload as ArrayBuffer)
            if (bytes.length !== 16384 || bytes.some((v, i) => v !== 255 - (i & 255))) {
              reject(new Error('Native PeerJS frame mismatch'))
              return
            }
            clearTimeout(timer)
            void connection.send(new Uint8Array([7]).buffer)
            resolve()
          })
        }
        peer.on('connection', listen)
        peer.on('error', reject)
        test.dial = to =>
          listen(
            peer.connect(to, {
              label,
              reliable: true,
              serialization: 'raw',
              metadata: { relays: [] },
            })
          )
      })
    },
    { instance, id, label }
  )
  const proc = spawn(binary, [instance, address, id, label, caller ? 'offer' : 'answer'], {
    stdio: ['ignore', 'pipe', 'inherit'],
    timeout: 30000,
  })
  const exited = new Promise<void>((resolve, reject) => {
    proc.on('error', reject)
    proc.on('close', code =>
      code === 0 ? resolve() : reject(new Error('Native peer exited ' + code))
    )
  })
  const browser = async () => {
    const line = await createInterface({ input: proc.stdout })[Symbol.asyncIterator]().next()
    if (line.done || !line.value.startsWith('rcp-')) throw new Error('Native registration failed')
    await page.evaluate(
      ({ to, caller }) => {
        const test = window as unknown as TestWindow
        if (!caller) test.dial(to)
        return test.received
      },
      { to: line.value, caller }
    )
  }
  try {
    await Promise.all([exited, browser()])
    console.log('ok', label, caller ? 'native offered' : 'browser offered')
  } finally {
    if (proc.exitCode === null) proc.kill()
    await page.close()
  }
}
for (const engine of [chromium, firefox]) {
  const browser = await engine.launch({ headless: true })
  try {
    console.log(engine.name())
    for (const caller of [true, false]) {
      for (const label of ['rcp1', 'rcp1b']) await check(await browser.newPage(), label, caller)
    }
  } finally {
    await browser.close()
  }
}
