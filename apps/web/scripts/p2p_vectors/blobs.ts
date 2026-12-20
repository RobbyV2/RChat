// Capture both directions of a bulk pipe over a fixed session. These are
// wire bytes from BulkLink, including both opening frames and the counters.
import { ManualClock, settle } from '../../app/lib/__tests__/p2p_net'
import { BULK, BulkLink } from '../../app/lib/p2p/blobs'
import { b64u } from '../../app/lib/p2p/canonical'
import { LOCAL } from '../../app/lib/p2p/limits'
import type { Pipe, Session } from '../../app/lib/p2p/session'
import { AT, bytesOfName, digestOf, FixedRandom } from './fixed'

export const blobsVectors = async () => {
  const clock = new ManualClock()
  clock.t = AT
  const rng = new FixedRandom('bulk link')
  const epoch = 7
  const keys = [bytesOfName('bulk sender', 32), bytesOfName('bulk holder', 32)]
  const h = digestOf('file')
  const payload = bytesOfName('final block', 93)
  const query = { t: 'blob_get', h, block: 257 }
  const reply = { t: 'blob_has_ok', rid: 3, have: [h], credit: 2 }
  const wire: string[][] = [[], []]
  const events: unknown[] = []
  const readers: ((data: Uint8Array) => void)[] = []
  const make = (side: number) => {
    const other = 1 - side
    const pipe: Pipe = {
      kind: 'bulk',
      remote: String(other),
      send(data) {
        wire[side].push(b64u(data))
        queueMicrotask(() => readers[other](data))
      },
      onData(fn) {
        readers[side] = fn
      },
      onClose() {},
      close() {},
    }
    const session = {
      epoch,
      waitBulkKeys: async (e: number) =>
        e === epoch ? { send: keys[side].slice(), recv: keys[other].slice() } : null,
    } as unknown as Session
    return new BulkLink(
      session,
      pipe,
      side === 0,
      {
        onOpen: () => events.push({ side, open: true }),
        onClose: (_, why) => events.push({ side, why }),
        onChunk: (hash, block, offset, data) =>
          events.push({ side, hash, block, offset, data: b64u(data) }),
        onMessage: message => events.push({ side, message }),
      },
      clock,
      { ...BULK, ...LOCAL.bulk }
    )
  }
  const [a, b] = await rng.use(() => [make(0), make(1)])
  const answers = [b.start(), a.start()]
  await settle()
  if (a.state !== 'open' || b.state !== 'open') throw new Error('bulk handshake failed')
  await Promise.all(answers)
  await a.send(query)
  await settle()
  await b.sendBlock(h, 257, payload)
  await b.send(reply)
  await settle()
  return {
    epoch,
    keys: keys.map(b64u),
    nonces: rng.taken(),
    query,
    reply,
    payload: b64u(payload),
    wire,
    events,
  }
}
