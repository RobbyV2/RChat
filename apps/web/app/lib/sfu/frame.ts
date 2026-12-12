import { instanceTag, INSTANCE_BYTES, type FrameKey, type FrameKeys } from './keys'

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
  return key ? openParsedFrame(f, key) : null
}

// The transform already parsed the header to request this instance's key.
export async function openParsedFrame(f: Parsed, key: CryptoKey): Promise<ArrayBuffer | null> {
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

// The messages a transform starts with. The worker side is e2ee.worker.ts.
export type FrameJob =
  { sframe: 'send'; port: MessagePort; key: FrameKey } | { sframe: 'receive'; port: MessagePort }

export type ReceiverReply = { keys: [number, Uint8Array, CryptoKey | null, number][]; flush?: true }
