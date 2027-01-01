import { expect, test } from 'bun:test'
import { openStore } from '../e2ee/storage'
import type { MeshLink, MeshNode } from '../mesh'
import { bindWakuNode } from '../waku'
import { own } from './helpers/fixture'
import { epoch, startTestRoom } from './mesh_peer_fixture'
import { waitFor } from './p2p_net'

async function receiver() {
  own(Object.getOwnPropertyDescriptor(navigator, 'locks'), old => {
    if (old) Object.defineProperty(navigator, 'locks', old)
    else Reflect.deleteProperty(navigator, 'locks')
  })
  Object.defineProperty(navigator, 'locks', { configurable: true, value: {} })
  const node: MeshNode = { number: 42, link: 'USB', preset: 'LONG_FAST', isLicensed: false }
  let radio!: (frame: Uint8Array) => void
  const link: MeshLink = {
    read: async () => node,
    setup: async () => node,
    close() {},
    peer: {
      async send() {
        throw new Error('Unexpected transmission')
      },
      listen(receive, signal) {
        radio = receive
        return new Promise<void>(resolve => signal.addEventListener('abort', () => resolve()))
      },
    },
  }
  const f = await startTestRoom(link, node, new AbortController().signal)
  f.time.set((epoch + 8 * 3600) * 1000)
  const peer = f.keys[0].own
  const frame = (i: number) =>
    peer.seal_reserved('message ' + i, i, 0, epoch + i * 120, 120, true, false)!
  const db = own(await openStore(f.storage), db => db.close())
  return { ...f, frame, radio, db }
}

async function relayedReceiver() {
  const f = await receiver()
  const pushed: Uint8Array[] = []
  let relay!: (bytes: Uint8Array) => void
  const stop = bindWakuNode(f.account, {
    session: f.mark.signal,
    revoked: new AbortController().signal,
    cluster: 2,
    expiresAt: f.time.now() + 60_000,
    authorized: () => true,
    async filter(topics, receive) {
      relay = bytes => receive(topics[0], bytes)
      return true
    },
    async lightpush(_, bytes) {
      pushed.push(bytes)
      return true
    },
  })
  if (!stop) throw new Error('Missing Waku binding')
  own(stop, stop => stop())
  await f.room.startRelay()
  return { ...f, pushed, relay }
}

test('a full Waku poll and radio frames display once in arrival order after storage', async () => {
  const f = await relayedReceiver()
  const frames = Array.from({ length: 101 }, (_, i) => f.frame(i))
  for (const frame of frames.slice(0, 100)) f.relay(frame)
  f.radio(frames[99])
  const radio = frames[100].slice()
  f.radio(radio)
  radio.fill(0)
  expect(f.lines).toHaveLength(0)
  expect(await f.db.get('meta', 'mesh-peer-receipts')).toHaveLength(1)
  f.relay(frames[16])
  await waitFor(() => f.lines.length === frames.length, 'all mesh receipts')
  expect(f.lines.map(line => line.text)).toEqual(frames.map((_, i) => 'message ' + i))
  expect(await f.db.get('meta', 'mesh-peer-receipts')).toHaveLength(frames.length)
  expect(f.pushed).toEqual([frames[100]])
  expect(f.stopped).toEqual([])
})

test('a restarted relay only gets new radio frames', async () => {
  const f = await relayedReceiver()
  const frames = [f.frame(1), f.frame(2), f.frame(3)]
  f.radio(frames[0])
  f.radio(frames[1])
  f.room.stopRelay()
  await f.room.startRelay()
  await waitFor(() => f.lines.length === 2, 'pending mesh receipts')
  f.radio(frames[1])
  f.radio(frames[2])
  await waitFor(() => f.lines.length === 3, 'new mesh receipt')
  expect(f.lines.map(line => line.text)).toEqual(['message 1', 'message 2', 'message 3'])
  expect(f.pushed).toEqual([frames[2]])
})

test('only distinct valid frames fill the queue and overflow ends the room visibly', async () => {
  const f = await receiver()
  const frames = Array.from({ length: 128 }, (_, i) => f.frame(i))
  for (const frame of frames) f.radio(frame)
  f.radio(frames[0])
  f.radio(frames[127])
  f.radio(new Uint8Array(43))
  expect(f.stopped).toEqual([])
  f.radio(f.frame(128))
  expect(f.stopped).toEqual([
    'Too many incoming mesh messages. Some messages were missed. Connect again.',
  ])
  expect(await f.db.get('meta', 'mesh-peer-receipts')).toHaveLength(1)
  expect(f.lines).toEqual([])
})

test('ending a session discards queued receipts and suppresses in-flight delivery', async () => {
  const f = await receiver()
  f.radio(f.frame(1))
  f.radio(f.frame(2))
  f.mark.abort()
  f.radio(f.frame(3))
  expect(await f.db.get('meta', 'mesh-peer-receipts')).toHaveLength(1)
  expect(f.lines).toEqual([])
  expect(f.stopped).toHaveLength(1)
})

test('a failed receipt write ends the room without displaying subsequent frames', async () => {
  const f = await receiver()
  await f.db.put('meta', 'invalid', 'mesh-peer-receipts')
  f.radio(f.frame(1))
  f.radio(f.frame(2))
  expect(await f.db.get('meta', 'mesh-peer-receipts')).toBe('invalid')
  expect(f.stopped).toEqual(['Mesh receipt storage is unavailable.'])
  expect(f.lines).toEqual([])
})
