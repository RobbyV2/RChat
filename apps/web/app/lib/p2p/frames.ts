import { anything, parseJson } from '../schema'
import { CanonicalError, fromB64u, jsonText } from './canonical'
import { answer, core, type FrameCipher, type Reassembler as Joiner } from './core_load'
import { decodePeer, encodePeer, InvalidPeerFrame } from './protobuf'

// Wire framing for P2P sessions. Every frame is type (1 byte) | length (4 bytes, big endian) |
// payload. Handshake frames carry the SIGMA-I messages; data frames are AES-256-GCM with a
// 96-bit counter nonce per direction: epoch (1 byte) | counter (8 bytes) | ciphertext. A counter
// that isn't exactly the next one is refused, so frames can't be replayed, dropped or reordered
// without the session noticing. Messages larger than one frame are chunked. The P2P module
// reads and writes them.

// B1/B2 open a bulk pipe (blobs.ts): the opener's key epoch and nonce, then the other nonce.
export const FrameType = { H1: 1, H2: 2, H3: 3, Data: 16, B1: 32, B2: 33 } as const

export type FrameType = (typeof FrameType)[keyof typeof FrameType]

const TYPES: number[] = Object.values(FrameType)

// A frame type of this version; a newer one's frames are skipped, at no cost.
export const knownFrame = (type: number): type is FrameType => TYPES.includes(type)

export const HEADER = 5
// Ciphertext per data frame: chunk header (5) + data + GCM tag (16).
export const FRAME_MAX = 16 * 1024
const DATA_HEADER = 9
const CHUNK_HEADER = 5
const TAG_LEN = 16
export const CHUNK_DATA = FRAME_MAX - CHUNK_HEADER - TAG_LEN
export const MESSAGE_MAX = 1024 * 1024
// The largest frame on the wire.
export const WIRE_MAX = HEADER + DATA_HEADER + FRAME_MAX
// The most bytes of one handshake message, and of a handshake frame on the wire. A version 2
// message carries hybrid keys and signatures.
export const HANDSHAKE_MAX = 48 * 1024
export const HANDSHAKE_WIRE_MAX = HEADER + HANDSHAKE_MAX

export class FrameError extends Error {}

const fail = (why: string): never => {
  throw new FrameError(why)
}

// What the module refused, as a frame error.
const framed = <T>(run: () => T): T => {
  try {
    return run()
  } catch (e) {
    return fail(e instanceof Error ? e.message : String(e))
  }
}

export const encodeFrame = (type: FrameType, payload: Uint8Array) =>
  core().encodeFrame(type, payload)

export const decodeFrame = (raw: ArrayBuffer | Uint8Array) => {
  const buf = raw instanceof Uint8Array ? raw : new Uint8Array(raw)
  const type = framed(() => core().frameType(buf))
  return { type, payload: buf.subarray(HEADER) }
}

// The nonce of a counter: four zero bytes, then the counter (big endian).
export const nonceOf = (counter: number) => {
  const n = new Uint8Array(12)
  new DataView(n.buffer).setBigUint64(4, BigInt(counter))
  return n
}

// ----- AES-256-GCM -----

export const gcmSeal = async (key: Uint8Array, nonce: Uint8Array, pt: Uint8Array) =>
  framed(() => core().gcmSeal(key, nonce, pt))

export const gcmOpen = async (key: Uint8Array, nonce: Uint8Array, ct: Uint8Array) =>
  framed(() => core().gcmOpen(key, nonce, ct))

// One direction of a session under one key. The counter advances on every frame.
export class Cipher {
  private c: FrameCipher

  constructor(raw: Uint8Array) {
    this.c = new (core().FrameCipher)(raw)
    raw.fill(0)
  }

  get counter() {
    return this.c.counter()
  }

  get bytes() {
    return this.c.bytes()
  }

  seal(pt: Uint8Array): Promise<{ counter: number; ct: Uint8Array }> {
    try {
      const counter = this.c.counter()
      return Promise.resolve({ counter, ct: framed(() => this.c.seal(pt)) })
    } catch (e) {
      return Promise.reject(e instanceof Error ? e : new FrameError(String(e)))
    }
  }

  // Refuses any counter but the expected one before decrypting, and consumes it either way: a
  // frame that fails to authenticate ends the session, so the counter never rolls back.
  async open(counter: number, ct: Uint8Array): Promise<Uint8Array> {
    return framed(() => this.c.open(counter, ct))
  }
}

export const dataPayload = (epoch: number, counter: number, ct: Uint8Array) =>
  core().dataPayload(epoch & 0xff, counter, ct)

export const parseData = (payload: Uint8Array) => {
  const read = answer<{ epoch: number; counter: number }>(framed(() => core().parseData(payload)))
  return { ...read, ct: payload.subarray(DATA_HEADER) }
}

// ----- Chunking -----

// Splits a message into chunk plaintexts: seq (4 bytes) | last (1 byte) | data.
export const chunk = (msg: Uint8Array): Uint8Array[] =>
  answer<string[]>(framed(() => core().chunk(msg))).map(fromB64u)

export class Reassembler {
  private r: Joiner

  constructor(max?: number) {
    this.r = new (core().Reassembler)(max)
  }

  // The whole message once its last chunk arrived, else null.
  push(pt: Uint8Array): Uint8Array | null {
    return framed(() => this.r.push(pt)) ?? null
  }
}

// ----- Messages -----

export interface Message {
  t: string
  [key: string]: unknown
}

const enc = new TextEncoder()
const dec = new TextDecoder('utf-8', { fatal: true })

export const PEER_PROTOBUF = 'pb1'

// A hello uses the original framing. A mutually advertised capability
// switches the subsequent session and its authenticated bulk control pipe.
// Extensions with no lossless representation keep the original framing,
// including malformed input that must reach the normal strike checks as-is.
export function encodeMessage(m: Message, protobuf = false) {
  if (protobuf) {
    try {
      const wire = encodePeer(m)
      if (wire) return wire
    } catch (error) {
      if (!(error instanceof InvalidPeerFrame || error instanceof CanonicalError)) throw error
    }
  }
  return enc.encode(JSON.stringify(m))
}

export function decodeApplication(b: Uint8Array, protobuf: boolean): Message | null {
  if (b.length > MESSAGE_MAX) return fail('message too large')
  // '{' cannot begin a length-delimited oneof. Never retry broken Protobuf
  // as another format. Unknown Protobuf cases cost rate but no strike.
  return protobuf && b[0] !== 0x7b ? framed(() => decodePeer(b)) : decodeMessage(b)
}

export const decodeMessage = (b: Uint8Array): Message => {
  const fault = core().messageFault(b)
  if (fault !== undefined) return fail(fault)
  const read = parseJson(dec.decode(b), anything)
  return read.ok ? (read.value as Message) : fail('message is not JSON')
}

// The capabilities a peer lists in a link or heads frame. This version reads the first CAPS_MAX;
// a newer peer's longer list is cut off there, not refused. Null: not a list of names.
export const CAPS_MAX = 16

export const readCaps = (x: unknown): string[] | null => {
  const caps = core().readCaps(x === undefined ? undefined : jsonText(x))
  return caps === undefined ? null : answer(caps)
}
