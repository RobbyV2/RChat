import { readdirSync, readFileSync, statSync } from 'node:fs'
import { join } from 'node:path'
import { ensureCrypto } from '../apps/web/app/lib/__tests__/helpers/crypto'
import { ensureP2pCore } from '../apps/web/app/lib/__tests__/helpers/p2p_core'
import { installRuntime } from '../apps/web/app/lib/p2p/bridge/runtime'

// Opens the bridge's store in the directory given and prints what it holds, for bridge.test.ts:
// `write` puts events into a plain and a sealed room first.

const [dir, phase] = process.argv.slice(2)
await installRuntime({ dataDir: dir })
// Keys and events hash and sign through the crypto and P2P modules.
await ensureCrypto()
await ensureP2pCore()
const { P2pStore } = await import('../apps/web/app/lib/p2p/db')
const { P2pNode } = await import('../apps/web/app/lib/p2p/node')
const { BRIDGE_DB, BRIDGE_NAME } = await import('../apps/web/app/lib/p2p/bridge/node')

const MARK = 'kept-under-the-device-key'
const store = await P2pStore.create(BRIDGE_DB)
const node = await P2pNode.open(
  {
    store,
    host: 'bridge',
    transport: {
      listen: async () => ({ close: () => {} }),
      dial: async () => {
        throw new Error('offline')
      },
    },
  },
  { name: BRIDGE_NAME }
)
const event = (room: string, n: number) =>
  ({
    id: `${room}-${n}`,
    room,
    type: 'msg',
    sender: 's',
    wire: {
      ev: { body: `${MARK} ${n}`, bytes: new Uint8Array([1, 2, n % 256]) },
      big: 2 ** 53 - 1,
    },
    depth: n,
    effTs: n,
    sortKey: String(n).padStart(8, '0'),
    receivedAt: n,
    seq: n,
    redacted: false,
    chan: 'c',
  }) as never
if (phase === 'write') {
  await store.sealing.setRoom('sealed', true)
  for (const room of ['plain', 'sealed']) {
    const tx = store.db.transaction('events', 'readwrite')
    for (let n = 0; n < 200; n++) await tx.store.put(event(room, n))
    await tx.done
  }
}
const newest = await store.db
  .transaction('events')
  .store.index('room_chan_sort')
  .openCursor(IDBKeyRange.bound(['sealed', 'c', ''], ['sealed', 'c', '￿']), 'prev')
type Held = { wire: { ev: { body: string; bytes: Uint8Array }; big: number } }
const one = (await store.db.get('events', 'sealed-7')) as Held
const plain = (await store.db.get('events', 'plain-7')) as Held
const files = readdirSync(join(dir, 'db')).map(f => readFileSync(join(dir, 'db', f)))
const onDisk = (text: string) => files.some(f => f.includes(text))
console.log(
  JSON.stringify({
    ik: node?.ik,
    peer: node?.peerId,
    name: node?.name,
    count: await store.db.count('events'),
    newest: newest?.value.id,
    body: one.wire.ev.body,
    bytes: [...plain.wire.ev.bytes],
    big: plain.wire.big,
    plainOnDisk: onDisk(MARK),
    secrets: (statSync(join(dir, 'device.json')).mode & 0o777).toString(8),
  })
)
store.close()
process.exit(0)
