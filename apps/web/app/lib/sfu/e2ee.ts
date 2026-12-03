import { instanceTag, INSTANCE_BYTES, type FrameKey, type FrameKeys, type SenderKeys } from './keys'

// A sealed frame: version 0x01, the key id and the counter as QUIC variable-length integers
// (RFC 9000 section 16) around the sender's 12-byte instance, then the AES-GCM ciphertext and
// tag. The header is the AAD and the nonce is 0x00000000 || u64(counter).
export const FRAME_VERSION = 1
const TAG_BYTES = 16
const VARINT_MAX = (1n << 62n) - 1n
export const REPLAY_WINDOW = 128

export const varint = (n: number | bigint): Uint8Array<ArrayBuffer> => {
  const v = BigInt(n)
  if (v < 0n || v > VARINT_MAX) throw new RangeError('Number out of range')
  const len = v < 64n ? 1 : v < 16384n ? 2 : v < 1n << 30n ? 4 : 8
  const out = new Uint8Array(len)
  let rest = v
  for (let i = len - 1; i >= 0; i--) {
    out[i] = Number(rest & 0xffn)
    rest >>= 8n
  }
  out[0] |= { 1: 0x00, 2: 0x40, 4: 0x80, 8: 0xc0 }[len] ?? 0
  return out
}

// The value and the bytes it took at `at`, or null when the bytes run out.
export const readVarint = (b: Uint8Array, at: number): [bigint, number] | null => {
  if (at >= b.length) return null
  const len = 1 << (b[at] >> 6)
  if (at + len > b.length) return null
  let v = BigInt(b[at] & 0x3f)
  for (let i = 1; i < len; i++) v = (v << 8n) | BigInt(b[at + i])
  return [v, len]
}

export const frameHeader = (
  id: number,
  instance: Uint8Array,
  counter: bigint
): Uint8Array<ArrayBuffer> => {
  if (instance.length !== INSTANCE_BYTES) throw new RangeError('Bad instance')
  const kid = varint(id)
  const ctr = varint(counter)
  const out = new Uint8Array(1 + kid.length + INSTANCE_BYTES + ctr.length)
  out[0] = FRAME_VERSION
  out.set(kid, 1)
  out.set(instance, 1 + kid.length)
  out.set(ctr, 1 + kid.length + INSTANCE_BYTES)
  return out
}

export const frameNonce = (counter: bigint): Uint8Array<ArrayBuffer> => {
  const out = new Uint8Array(12)
  new DataView(out.buffer).setBigUint64(4, counter)
  return out
}

interface Parsed {
  id: number
  instance: Uint8Array
  counter: bigint
  header: Uint8Array<ArrayBuffer>
  body: Uint8Array<ArrayBuffer>
}

export const parseFrame = (b: Uint8Array<ArrayBuffer>): Parsed | null => {
  if (b.length === 0 || b[0] !== FRAME_VERSION) return null
  const kid = readVarint(b, 1)
  if (!kid || kid[0] > BigInt(Number.MAX_SAFE_INTEGER)) return null
  const at = 1 + kid[1]
  if (at + INSTANCE_BYTES > b.length) return null
  const ctr = readVarint(b, at + INSTANCE_BYTES)
  if (!ctr) return null
  const end = at + INSTANCE_BYTES + ctr[1]
  if (b.length < end + TAG_BYTES) return null
  return {
    id: Number(kid[0]),
    instance: b.slice(at, at + INSTANCE_BYTES),
    counter: ctr[0],
    header: b.subarray(0, end),
    body: b.subarray(end),
  }
}

export async function sealFrame(
  data: ArrayBuffer,
  k: FrameKey,
  counter: bigint
): Promise<ArrayBuffer> {
  const header = frameHeader(k.id, k.instance, counter)
  const sealed = new Uint8Array(
    await crypto.subtle.encrypt(
      { name: 'AES-GCM', iv: frameNonce(counter), additionalData: header, tagLength: 128 },
      k.key,
      data
    )
  )
  const out = new Uint8Array(header.length + sealed.length)
  out.set(header)
  out.set(sealed, header.length)
  return out.buffer
}

// Per key and instance, the highest counter opened and a bitmap of the 128 below it.
interface Window {
  top: bigint
  bits: bigint
}
const MASK = (1n << BigInt(REPLAY_WINDOW)) - 1n
const windows = new WeakMap<CryptoKey, Map<string, Window>>()

const fresh = (w: Window | undefined, c: bigint) => {
  if (!w || c > w.top) return true
  const d = w.top - c
  return d < BigInt(REPLAY_WINDOW) && ((w.bits >> d) & 1n) === 0n
}

const mark = (key: CryptoKey, tag: string, c: bigint) => {
  let per = windows.get(key)
  if (!per) windows.set(key, (per = new Map()))
  const w = per.get(tag)
  if (!fresh(w, c)) return false
  if (!w) per.set(tag, { top: c, bits: 1n })
  else if (c > w.top) {
    const shift = c - w.top
    w.bits = shift >= BigInt(REPLAY_WINDOW) ? 1n : ((w.bits << shift) | 1n) & MASK
    w.top = c
  } else w.bits |= 1n << (w.top - c)
  return true
}

// The frame's plaintext, or null for anything that doesn't open: a damaged or truncated frame,
// an unknown key, a wrong tag, or a counter already opened or older than the replay window.
export async function openFrame(data: ArrayBuffer, keys: FrameKeys): Promise<ArrayBuffer | null> {
  const f = parseFrame(new Uint8Array(data))
  if (!f) return null
  const key = keys.get(f.id, f.instance)
  if (!key) return null
  const tag = instanceTag(f.id, f.instance)
  if (!fresh(windows.get(key)?.get(tag), f.counter)) return null
  let plain: ArrayBuffer
  try {
    plain = await crypto.subtle.decrypt(
      { name: 'AES-GCM', iv: frameNonce(f.counter), additionalData: f.header, tagLength: 128 },
      key,
      f.body
    )
  } catch {
    return null
  }
  return mark(key, tag, f.counter) ? plain : null
}

interface EncodedStreams {
  readable: ReadableStream
  writable: WritableStream
}
type Legacy = { createEncodedStreams?: () => EncodedStreams }

const scriptTransform = () =>
  typeof RTCRtpScriptTransform === 'undefined' ? null : RTCRtpScriptTransform

const legacyStreams = () =>
  typeof RTCRtpSender !== 'undefined' &&
  typeof (RTCRtpSender.prototype as Legacy).createEncodedStreams === 'function'

export const e2eeSupported = (): boolean =>
  typeof Worker !== 'undefined' && (scriptTransform() !== null || legacyStreams())

// What a peer connection needs at creation so its frames can be transformed: Chromium's older
// encoded streams only work on connections made with this flag.
export const frameConfig = (): RTCConfiguration =>
  scriptTransform() === null && legacyStreams()
    ? ({ encodedInsertableStreams: true } as RTCConfiguration)
    : {}

// The messages a transform starts with. The worker side is e2ee.worker.ts.
export type FrameJob =
  { sframe: 'send'; port: MessagePort; key: FrameKey } | { sframe: 'receive'; port: MessagePort }

export type ReceiverReply = { keys: [number, Uint8Array, CryptoKey | null, number][]; flush?: true }

let transformWorker: Worker | null = null
const frameWorker = () =>
  (transformWorker ??= new Worker(new URL('../p2p/p2p.worker.ts', import.meta.url), {
    type: 'module',
  }))

// Ends the transform worker; the next protected sender or receiver starts a new one.
export const endFrameWorker = () => {
  transformWorker?.terminate()
  transformWorker = null
}

const attach = (target: RTCRtpSender | RTCRtpReceiver, job: FrameJob, transfer: Transferable[]) => {
  const Script = scriptTransform()
  if (Script) {
    target.transform = new Script(frameWorker(), job, transfer)
    return
  }
  const streams = (target as Legacy).createEncodedStreams?.()
  if (!streams) throw new Error('Encoded transforms are not supported')
  frameWorker().postMessage({ ...job, ...streams }, [
    ...transfer,
    streams.readable as unknown as Transferable,
    streams.writable as unknown as Transferable,
  ])
}

const attached = new WeakSet<SenderKeys>()

// Seals every frame `s` sends under `keys`, from now on. One SenderKeys feeds one transform.
export function protectSender(s: RTCRtpSender, keys: SenderKeys): void {
  if (attached.has(keys)) throw new Error('These sender keys are already attached')
  attached.add(keys)
  const { port1, port2 } = new MessageChannel()
  attach(s, { sframe: 'send', port: port2, key: keys.current() }, [port2])
  keys.onRotate(() => port1.postMessage({ key: keys.current() }))
}

const ASKED_MAX = 64

// Opens every frame `r` receives with `keys`, dropping those that don't open. The worker asks
// for each key id and instance it meets; after a rotation every asked pair is answered again.
// Attach it before the receiver's first frame (when the transceiver is made, or in `ontrack`):
// Chromium never hands a script transform the frames of a receiver that already runs.
export function protectReceiver(r: RTCRtpReceiver, keys: FrameKeys): void {
  const { port1, port2 } = new MessageChannel()
  const asked = new Map<string, [number, Uint8Array]>()
  const refs = new WeakMap<CryptoKey, number>()
  let next = 1
  const ref = (k: CryptoKey | null) => {
    if (!k) return 0
    let n = refs.get(k)
    if (!n) refs.set(k, (n = next++))
    return n
  }
  const answer = ([id, instance]: [number, Uint8Array]): ReceiverReply['keys'][number] => {
    const k = keys.get(id, instance)
    return [id, instance, k, ref(k)]
  }
  port1.onmessage = (e: MessageEvent<{ need?: [number, Uint8Array] }>) => {
    const need = e.data.need
    if (!need) return
    const tag = instanceTag(need[0], need[1])
    asked.delete(tag)
    asked.set(tag, need)
    if (asked.size > ASKED_MAX) asked.delete(asked.keys().next().value as string)
    port1.postMessage({ keys: [answer(need)] } satisfies ReceiverReply)
  }
  keys.onRotate(() =>
    port1.postMessage({
      keys: [...asked.values()].map(answer),
      flush: true,
    } satisfies ReceiverReply)
  )
  attach(r, { sframe: 'receive', port: port2 }, [port2])
}
