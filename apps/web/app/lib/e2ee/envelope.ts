// The envelope all encrypted content travels in, as the page reads it: its header, the size its
// content may take, the inner payload's fields, and the marks it shows. The encryption module
// seals and opens it.

import { int, jsonObject, jsonOr, lit, merged, obj, str } from '../schema'
import { cat, hex, lp, readOpaque, utf8 } from './bytes'
import type { Pad } from './notices'
import { SIG_LEN } from './profile'

// 1 message, 2 edit, 3 react, 4 vote, 5 poll close.
export type Row = 1 | 2 | 3 | 4 | 5
export type Scope = `c:${number}` | `d:${number}`

// The place a ciphertext is bound to.
export interface AadFields {
  // The group id, in hex.
  group: string
  epoch: number
  leaf: number
  // 0, or a disappearing timer in seconds.
  timer: number
  // The timer's window the content was sealed in; 0 without a timer.
  window: number
  row: Row
  scope: Scope
  // 0 when none.
  threadRoot: number
  // 0 for a new message, else the message the row is about.
  target: number
}

export interface Inner {
  v: 1
  k: string
  id: string
  // When the sender made it, in milliseconds.
  ts: number
  from: { u: string; d: string }
  exp: number
  fk: string
  [field: string]: unknown
}

// The most bytes a padded plaintext holds.
export const ENVELOPE_MAX = 65_536

const TAG_LEN = 16
const FIVE_MINUTES = 300

// What the sending device signs.
export const sigInput = (aad: Uint8Array, inner: Uint8Array) =>
  cat(lp('rchat envelope sig v1'), aad, inner)

const BUCKETS: Record<Exclude<Pad, 'off'>, readonly number[]> = {
  standard: [256, 1_024, 4_096, 16_384, 65_536],
  large: [4_096, 16_384, 65_536],
}

// The size a plaintext of `len` bytes is padded to; null when it passes the most an envelope holds.
export const bucket = (pad: Pad, len: number): number | null => {
  if (pad !== 'off') return BUCKETS[pad].find(size => len <= size) ?? null
  const size = Math.ceil(len / 16) * 16
  return size <= ENVELOPE_MAX ? size : null
}

const plainLen = (inner: number) => 4 + inner + SIG_LEN

const SURROGATES = /[\uD800-\uDBFF][\uDC00-\uDFFF]|[\uD800-\uDFFF]/g
// eslint-disable-next-line no-control-regex
const CONTROLS = /[\u0000-\u0008\u000B-\u001F]/g

// Text as it is sealed: control characters other than tab and newline are dropped, and half a
// surrogate pair becomes U+FFFD.
export const cleanText = (text: string) =>
  text.replace(CONTROLS, '').replace(SURROGATES, s => (s.length === 2 ? s : '\uFFFD'))

const innerBytes = (inner: Inner) => utf8(JSON.stringify(inner))

// Whether `inner` and its signature fit an envelope.
export const encodedFits = (inner: Inner, pad: Pad) =>
  bucket(pad, plainLen(innerBytes(inner).length)) !== null

export interface Header {
  group: string
  epoch: number
  leaf: number
  timer: number
  window: number
  nonce: Uint8Array
  ciphertext: Uint8Array
}

// Reads envelope bytes; null when they are not an envelope.
export const decodeEnvelope = (b: Uint8Array): Header | null => {
  if (b[0] !== 1) return null
  const id = readOpaque(b, 1)
  if (!id || b.length < id.end + 32) return null
  const view = new DataView(b.buffer, b.byteOffset + id.end, 32)
  const epoch = view.getBigUint64(0)
  const ct = readOpaque(b, id.end + 32)
  if (!ct || ct.end !== b.length || epoch > BigInt(Number.MAX_SAFE_INTEGER)) return null
  const header = {
    group: hex(id.bytes),
    epoch: Number(epoch),
    leaf: view.getUint32(8),
    timer: view.getUint32(12),
    window: view.getUint32(16),
    nonce: b.slice(id.end + 20, id.end + 32),
    ciphertext: ct.bytes,
  }
  const sized = ct.bytes.length >= TAG_LEN && ct.bytes.length <= ENVELOPE_MAX + TAG_LEN
  return sized && (header.timer !== 0 || header.window === 0) ? header : null
}

const innerSchema = obj({
  v: lit(1),
  k: str(),
  id: str(),
  ts: int({ min: 0 }),
  from: obj({ u: str(), d: str() }),
  exp: int({ min: 0, max: 0xffffffff }),
  fk: str(),
})

const decoder = new TextDecoder('utf-8', { fatal: true })

// Reads the fields every inner payload has, keeping the others as they are.
export const parseInner = (bytes: Uint8Array): Inner | null => {
  let text: string
  try {
    text = decoder.decode(bytes)
  } catch {
    return null
  }
  return jsonOr(text, merged<Inner>(jsonObject, innerSchema), null)
}

// What an envelope opened to: the inner payload, its bytes as signed, the signature and the AAD
// it was signed with (a forward carries them, a report reveals them).
export interface SignedInner {
  inner: Inner
  raw: Uint8Array
  sig: Uint8Array
  aad: Uint8Array
}

export type Opened =
  | ({ ok: true; application?: string } & SignedInner)
  // Signed by `signer`, but naming another account or device as its sender.
  | ({ ok: false; reason: 'sender' } & SignedInner)
  | { ok: false; reason: 'group' | 'epoch' | 'decrypt' | 'signature' | 'frank' | 'timer' }

// What a device saw of each epoch, keyed `${group}:${epoch}`: the highest message id when the
// epoch ended, and the server time of the commit that ended it, in seconds.
export interface Seen {
  highestIdAtEnd: Map<string, number>
  epochEnds: Map<string, number>
}

export type Mark = 'late' | 'replay' | 'time' | 'unexplained_ping'

const texts = (x: unknown) =>
  Array.isArray(x) ? x.filter((m): m is string => typeof m === 'string') : []

// The marks a stored row shows beside its opened content. `created_at` is the server's time in
// seconds; `firstIdByInnerId` names the lowest row id seen for each inner id of the group.
export const marks = (
  row: {
    id: number
    group: string
    epoch: number
    created_at: number
    mentions: string[]
    reply_to: number | null
  },
  inner: Inner,
  seen: Seen,
  firstIdByInnerId: Map<string, number>
): Mark[] => {
  const out: Mark[] = []
  const key = `${row.group}:${row.epoch}`
  const highest = seen.highestIdAtEnd.get(key)
  const end = seen.epochEnds.get(key)
  const after = highest !== undefined && row.id > highest
  const past = end !== undefined && row.created_at > end + FIVE_MINUTES
  if (after || past) out.push('late')
  const first = firstIdByInnerId.get(inner.id)
  if (first !== undefined && first < row.id) out.push('replay')
  if (Math.abs(inner.ts - row.created_at * 1000) > FIVE_MINUTES * 1000) out.push('time')
  const meant = new Set(texts(inner.mentions))
  const reply = typeof inner.reply_to === 'number' ? inner.reply_to : null
  const stray = row.mentions.some(m => !meant.has(m))
  if (stray || (row.reply_to !== null && row.reply_to !== reply)) out.push('unexplained_ping')
  return out
}
